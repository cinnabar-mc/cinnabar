// Package streamnet provides local control and framed session transports.
package streamnet

import (
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"net"
	"sync"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

const (
	// MaxFrameLen is the largest frame ReadPacket accepts from a client.
	MaxFrameLen = bridgecontract.MaxFrameLen
	maxFrameLen = MaxFrameLen
	// MaxCoreFrameLen is the largest frame Write sends, room for one whole upstream batch.
	MaxCoreFrameLen = bridgecontract.MaxCoreFrameLen
)

var (
	// ErrInvalidFrameLength is returned for an empty local transport frame.
	ErrInvalidFrameLength = errors.New("streamnet: frame length must be positive")
	// ErrFrameTooLarge is returned when a local transport frame exceeds its direction's limit.
	ErrFrameTooLarge = errors.New("streamnet: frame too large")
)

// FramedConn wraps a net.Conn with an unsigned 32-bit big-endian length prefix.
// Each Write is one complete frame and ReadPacket reads one complete frame.
type FramedConn struct {
	net.Conn
	writeMu     sync.Mutex
	writeHeader [4]byte
	parts       [3][]byte
	buffers     net.Buffers
	closeOnce   sync.Once
	closeErr    error

	aheadMu  sync.Mutex
	ahead    chan framedRead // the read-ahead frame ReadPacket must return next
	peerDone chan struct{}
}

type framedRead struct {
	payload []byte
	err     error
}

// FramePayloadReader lets remote transports buffer payloads incrementally after the shared header
// validation. ReadFramePayload must read exactly size bytes or return a read error.
type FramePayloadReader interface {
	ReadFramePayload(size int) ([]byte, error)
}

// NewFramedConn wraps conn in the local bridge framing contract.
func NewFramedConn(conn net.Conn) *FramedConn {
	return &FramedConn{Conn: conn}
}

// PeerDone reads the next frame ahead and returns a channel closed if that read ends the
// connection; ReadPacket still returns the frame or error in order. Call it only while no
// ReadPacket is in flight.
func (c *FramedConn) PeerDone() <-chan struct{} {
	c.aheadMu.Lock()
	defer c.aheadMu.Unlock()
	if c.peerDone != nil {
		return c.peerDone
	}
	done, ahead := make(chan struct{}), make(chan framedRead, 1)
	c.peerDone, c.ahead = done, ahead
	go func() {
		payload, err := c.readFrame()
		if err != nil {
			close(done)
		}
		ahead <- framedRead{payload: payload, err: err}
	}()
	return done
}

// Close closes the underlying transport once.
func (c *FramedConn) Close() error {
	c.closeOnce.Do(func() {
		c.closeErr = c.Conn.Close()
	})
	return c.closeErr
}

// ReadPacket reads exactly one framed payload. A clean EOF is only returned
// when it occurs between frames.
func (c *FramedConn) ReadPacket() ([]byte, error) {
	c.aheadMu.Lock()
	ahead := c.ahead
	c.ahead, c.peerDone = nil, nil
	c.aheadMu.Unlock()
	if ahead != nil {
		read := <-ahead
		return read.payload, read.err
	}
	return c.readFrame()
}

func (c *FramedConn) readFrame() ([]byte, error) {
	var header [4]byte
	if _, err := io.ReadFull(c.Conn, header[:]); err != nil {
		return nil, fmt.Errorf("streamnet: read frame header: %w", classifyTerminalError(err))
	}
	length := binary.BigEndian.Uint32(header[:])
	if err := validateFrameLength(uint64(length), MaxFrameLen); err != nil {
		return nil, err
	}
	var payload []byte
	var err error
	if reader, ok := c.Conn.(FramePayloadReader); ok {
		payload, err = reader.ReadFramePayload(int(length))
	} else {
		payload = make([]byte, int(length))
		_, err = io.ReadFull(c.Conn, payload)
	}
	if err != nil {
		if errors.Is(err, io.EOF) {
			err = io.ErrUnexpectedEOF
		}
		return nil, fmt.Errorf("streamnet: read frame payload: %w", err)
	}
	return payload, nil
}

// Write writes b as one complete framed payload. Concurrent calls remain
// frame-atomic and preserve mutex acquisition order.
func (c *FramedConn) Write(b []byte) (int, error) {
	return c.WriteParts(b, nil)
}

// WriteParts sends the concatenation as one frame without copying either part.
func (c *FramedConn) WriteParts(b, tail []byte) (int, error) {
	size := uint64(len(b)) + uint64(len(tail))
	if err := validateFrameLength(size, MaxCoreFrameLen); err != nil {
		return 0, err
	}

	c.writeMu.Lock()
	defer c.writeMu.Unlock()

	header := c.writeHeader[:]
	binary.BigEndian.PutUint32(header, uint32(size))
	var written int64
	var err error
	if vectoredConn(c.Conn) {
		c.parts = [3][]byte{header, b, tail}
		c.buffers = c.parts[:2]
		if len(tail) > 0 {
			c.buffers = c.parts[:]
		}
		written, err = c.buffers.WriteTo(c.Conn)
		clear(c.parts[:])
		c.buffers = nil
	}
	if err == nil && written < int64(len(header))+int64(size) {
		// A Windows WSASend may successfully complete only part of the frame.
		written, err = finishFrame(c.Conn, header, b, tail, written)
	}
	if written < int64(len(header)) {
		return 0, fmt.Errorf("streamnet: write frame header: %w", classifyTerminalError(err))
	}
	n := int(written) - len(header)
	if err != nil {
		return n, fmt.Errorf("streamnet: write frame payload: %w", classifyTerminalError(err))
	}
	return n, nil
}

func validateFrameLength(length, maximum uint64) error {
	if length == 0 {
		return ErrInvalidFrameLength
	}
	if length > maximum {
		return fmt.Errorf("%w: got %d bytes, maximum is %d", ErrFrameTooLarge, length, maximum)
	}
	return nil
}

// vectoredConn reports conns whose net.Buffers path writes the frame in one
// vectored call; a short completion is finished by the caller.
func vectoredConn(conn net.Conn) bool {
	switch conn.(type) {
	case *net.UnixConn, *net.TCPConn:
		return true
	default:
		return false
	}
}

// finishFrame resumes a partially written frame at its absolute byte offset.
func finishFrame(w io.Writer, header, payload, tail []byte, written int64) (int64, error) {
	skip := written
	for _, part := range [][]byte{header, payload, tail} {
		if skip >= int64(len(part)) {
			skip -= int64(len(part))
			continue
		}
		n, err := writeFull(w, part[skip:])
		written += int64(n)
		if err != nil {
			return written, err
		}
		skip = 0
	}
	return written, nil
}

func writeFull(w io.Writer, p []byte) (int, error) {
	written := 0
	for written < len(p) {
		n, err := w.Write(p[written:])
		written += n
		if err != nil {
			return written, err
		}
		if n == 0 {
			return written, io.ErrNoProgress
		}
	}
	return written, nil
}
