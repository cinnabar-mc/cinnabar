package httphealth

import (
	"context"
	"net"
	"net/http"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"
)

// unpluggableConn drops everything written once unplugged, without an error, like a TCP
// connection whose network interface is gone.
type unpluggableConn struct {
	net.Conn
	unplugged atomic.Bool
}

func (conn *unpluggableConn) Write(p []byte) (int, error) {
	if conn.unplugged.Load() {
		return len(p), nil
	}
	return conn.Conn.Write(p)
}

// pipeListener accepts the server ends of in-memory connections.
type pipeListener struct {
	conns  chan net.Conn
	closed chan struct{}
}

func (listener pipeListener) Accept() (net.Conn, error) {
	select {
	case conn := <-listener.conns:
		return conn, nil
	case <-listener.closed:
		return nil, net.ErrClosed
	}
}

func (listener pipeListener) Close() error   { close(listener.closed); return nil }
func (listener pipeListener) Addr() net.Addr { return &net.TCPAddr{} }

func TestDefaultTransportReplacesUnpluggedHTTP2Connection(t *testing.T) {
	transport := http.DefaultTransport.(*http.Transport).Clone()
	var protocols http.Protocols
	protocols.SetUnencryptedHTTP2(true)
	transport.Protocols = &protocols
	transport.Proxy = nil

	synctest.Test(t, func(t *testing.T) {
		listener := pipeListener{conns: make(chan net.Conn), closed: make(chan struct{})}
		server := &http.Server{Protocols: &protocols, Handler: http.HandlerFunc(func(http.ResponseWriter, *http.Request) {})}
		go server.Serve(listener)
		defer server.Close()

		var dialed []*unpluggableConn
		transport.DialContext = func(context.Context, string, string) (net.Conn, error) {
			client, remote := net.Pipe()
			conn := &unpluggableConn{Conn: client}
			dialed = append(dialed, conn)
			listener.conns <- remote
			return conn, nil
		}
		defer transport.CloseIdleConnections()
		get := func() error {
			// One second past the 20 seconds a dead connection may stay in use.
			ctx, cancel := context.WithTimeout(t.Context(), 21*time.Second)
			defer cancel()
			request, err := http.NewRequestWithContext(ctx, http.MethodGet, "http://service.test/", nil)
			if err != nil {
				return err
			}
			response, err := transport.RoundTrip(request)
			if err != nil {
				return err
			}
			return response.Body.Close()
		}

		if err := get(); err != nil {
			t.Fatalf("request before the network change: %v", err)
		}
		dialed[0].unplugged.Store(true)
		if err := get(); err == nil {
			t.Fatal("request on the unplugged connection succeeded")
		}
		if err := get(); err != nil {
			t.Fatalf("request after the network change: %v", err)
		}
		if len(dialed) != 2 {
			t.Fatalf("dialed %d connections, want 2", len(dialed))
		}
	})
}
