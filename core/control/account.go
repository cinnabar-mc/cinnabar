package control

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"net"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

const (
	methodRealmsList     = bridgecontract.MethodRealmsList
	methodFriendsList    = bridgecontract.MethodFriendsList
	methodConnect        = bridgecontract.MethodConnect
	methodAccountStatus  = bridgecontract.MethodAccountStatus
	methodSignOut        = bridgecontract.MethodSignOut
	methodEvents         = bridgecontract.MethodEvents
	methodServerTrust    = bridgecontract.MethodServerTrustAnswer
	codeSignedOut        = bridgecontract.RPCSignedOut
	codeServiceFailed    = bridgecontract.RPCServiceFailed
	codeInvalidTarget    = bridgecontract.RPCInvalidTarget
	codeServicesDisabled = bridgecontract.RPCServicesDisabled

	// serviceCallTimeout bounds one catalog or sign-out call.
	serviceCallTimeout = 45 * time.Second
	maxTargetValueLen  = 255
)

// Sign-in states reported in AuthV1.State.
const (
	AuthOffline      = bridgecontract.AuthOffline // the core runs without a Microsoft account
	AuthSignedOut    = bridgecontract.AuthSignedOut
	AuthAwaitingCode = bridgecontract.AuthAwaitingCode
	AuthSignedIn     = bridgecontract.AuthSignedIn
	AuthFailed       = bridgecontract.AuthFailed
)

// Connect target kinds accepted by connect.v1.
const (
	TargetServer    = bridgecontract.TargetServer
	TargetRealm     = bridgecontract.TargetRealm
	TargetFriend    = bridgecontract.TargetFriend
	TargetGathering = bridgecontract.TargetGathering // an experience ID, joined when the connect is selected
	TargetLAN       = bridgecontract.TargetLAN       // a listed NetherNet LAN world's network ID
	// TargetWorldInvite is a listed Xbox world invite's opaque ID.
	TargetWorldInvite = bridgecontract.TargetWorldInvite
)

var (
	// ErrSignedOut is returned by Services when no Microsoft session is available.
	ErrSignedOut = errors.New("control: not signed in")
	// ErrInvalidTarget is returned by Services.Connect for a malformed target.
	ErrInvalidTarget = errors.New("control: invalid connect target")
)

// Services is the launcher backend behind the account, catalog and connect methods.
type Services interface {
	Realms(ctx context.Context) ([]Realm, error)
	Friends(ctx context.Context) ([]Friend, error)
	// Connect selects the upstream for the next client connection.
	Connect(ctx context.Context, kind, value string) error
	// SignOut deletes the cached Microsoft tokens.
	SignOut() error
}

// Realm is one Realm on the realms grid; the details are optional.
type Realm struct {
	Name          string `json:"name"`
	State         string `json:"state"`
	Target        string `json:"target"`
	Owner         string `json:"owner,omitempty"`
	MOTD          string `json:"motd,omitempty"`
	WorldType     string `json:"world_type,omitempty"`
	OnlinePlayers int    `json:"online_players"`
	MaxPlayers    int    `json:"max_players,omitempty"`
	DaysLeft      int    `json:"days_left,omitempty"`
	Expired       bool   `json:"expired,omitempty"`
	Member        bool   `json:"member,omitempty"` // joined, not owned
}

// Friend is one Xbox friend's joinable world.
type Friend struct {
	Gamertag   string `json:"gamertag"`
	XUID       string `json:"xuid"`
	WorldName  string `json:"world_name"`
	Members    int    `json:"members"`
	MaxMembers int    `json:"max_members"`
	HandleID   string `json:"handle_id,omitempty"`
	Address    string `json:"address,omitempty"`
	// Destination is one of the bridge contract's FriendDestination values.
	Destination string `json:"destination,omitempty"`
}

// AuthV1 is the sign-in state; secrets and raw errors never appear in it.
type AuthV1 struct {
	State           string `json:"state"`
	VerificationURI string `json:"verification_uri,omitempty"`
	UserCode        string `json:"user_code,omitempty"`
	Gamertag        string `json:"gamertag,omitempty"`
	XUID            string `json:"xuid,omitempty"` // needs no request while the saved access token is valid
	Reason          string `json:"reason,omitempty"`
}

// DisconnectV1 is the server's most recent disconnect reason.
type DisconnectV1 struct {
	Reason   int32  `json:"reason"`
	Message  string `json:"message"`
	Sequence uint64 `json:"sequence"` // increases with every disconnect
}

// EventsV1 is the pollable event surface: auth state plus the newest disconnect and transfer.
type EventsV1 struct {
	SchemaVersion uint32        `json:"schema_version"`
	Auth          AuthV1        `json:"auth"`
	Disconnect    *DisconnectV1 `json:"disconnect,omitempty"`
	Transfer      *TransferV1   `json:"transfer,omitempty"`
	// Connect is the join's live stage while the core prepares it.
	Connect *ConnectProgress `json:"connect,omitempty"`
	// ServerTrust is the join's pending question whether to trust a NetherNet server.
	ServerTrust *ServerTrustPrompt `json:"server_trust,omitempty"`
	// CinnabarRelease is the newest release the Cinnabar API announced on the client's channel.
	CinnabarRelease *CinnabarReleaseV1 `json:"cinnabar_release,omitempty"`
	// CinnabarServersRevision is the newest server directory revision the Cinnabar API announced.
	CinnabarServersRevision uint64 `json:"cinnabar_servers_revision,omitempty"`
}

// ConnectProgress is the preparing join's stage; an empty Stage means no join is being prepared.
type ConnectProgress struct {
	Stage         string `json:"stage"`
	PacksDone     uint32 `json:"packs_done,omitempty"`
	PacksTotal    uint32 `json:"packs_total,omitempty"`
	ReceivedBytes uint64 `json:"received_bytes,omitempty"`
	TotalBytes    uint64 `json:"total_bytes,omitempty"`
}

// ServerTrustPrompt asks whether to trust the NetherNet server at URL before joining it.
type ServerTrustPrompt struct {
	ID  uint64 `json:"id"`
	URL string `json:"url"`
}

type accountResultV1 struct {
	SchemaVersion uint32 `json:"schema_version"`
	Account       AuthV1 `json:"account"`
}

type realmsResultV1 struct {
	SchemaVersion uint32  `json:"schema_version"`
	Realms        []Realm `json:"realms"`
}

type friendsResultV1 struct {
	SchemaVersion uint32   `json:"schema_version"`
	Friends       []Friend `json:"friends"`
}

type emptyResultV1 struct {
	SchemaVersion uint32 `json:"schema_version"`
}

func isServiceMethod(method string) bool {
	switch method {
	case methodRealmMembership, methodRealmLeave, methodRealmsList, methodFriendsList, methodFriendsPeople, methodLANWorlds, methodConnect, methodAccountStatus, methodSignOut, methodEvents, methodServerTrust, methodWorldInvites, methodDismissWorldInvite:
		return true
	}
	return isScreenMethod(method)
}

// SetAuth publishes the sign-in state.
func (store *Store) SetAuth(auth AuthV1) {
	store.mu.Lock()
	if auth.State != store.auth.State || auth.XUID != store.auth.XUID {
		if store.cancelAuth != nil {
			store.cancelAuth()
			store.authContext, store.cancelAuth = nil, nil
		}
		if auth.State == AuthSignedIn && auth.XUID != "" {
			store.authContext, store.cancelAuth = context.WithCancel(context.Background())
		}
	}
	store.auth = auth
	store.mu.Unlock()
}

// signInContext identifies the current sign-in and ends when that account is withdrawn.
func (store *Store) signInContext(xuid string) context.Context {
	store.mu.RLock()
	defer store.mu.RUnlock()
	if store.auth.XUID != xuid {
		return nil
	}
	return store.authContext
}

// Auth returns the sign-in state.
func (store *Store) Auth() AuthV1 {
	store.mu.RLock()
	defer store.mu.RUnlock()
	return store.auth
}

// ObserveDisconnect records the server's disconnect reason until the next admission attempt begins.
func (store *Store) ObserveDisconnect(reason int32, message string) {
	store.mu.Lock()
	store.disconnects++
	store.disconnect = &DisconnectV1{Reason: reason, Message: message, Sequence: store.disconnects}
	store.mu.Unlock()
}

// Events returns the pollable event snapshot.
func (store *Store) Events() EventsV1 {
	store.mu.RLock()
	defer store.mu.RUnlock()
	events := EventsV1{SchemaVersion: bridgecontract.ControlSchemaVersion, Auth: store.auth, CinnabarServersRevision: store.cinnabarServers}
	if store.disconnect != nil {
		pending := *store.disconnect
		events.Disconnect = &pending
	}
	if store.transfer != nil {
		pending := *store.transfer
		events.Transfer = &pending
	}
	if store.connect != nil {
		progress := *store.connect
		events.Connect = &progress
	}
	if store.trustPrompt != nil {
		prompt := *store.trustPrompt
		events.ServerTrust = &prompt
	}
	if store.cinnabarRelease != nil {
		release := *store.cinnabarRelease
		events.CinnabarRelease = &release
	}
	return events
}

// ObserveServerTrust publishes a pending trust prompt, or withdraws it once it is no longer pending.
func (store *Store) ObserveServerTrust(prompt ServerTrustPrompt, pending bool) {
	store.mu.Lock()
	defer store.mu.Unlock()
	switch {
	case pending && (store.trustPrompt == nil || prompt.ID > store.trustPrompt.ID):
		store.trustPrompt = &prompt
	case store.trustPrompt != nil && store.trustPrompt.ID == prompt.ID:
		store.trustPrompt = nil
	}
}

// SetServerTrustAnswer installs the receiver of the client's trust answers.
func (store *Store) SetServerTrustAnswer(answer func(id uint64, trusted bool) bool) {
	store.mu.Lock()
	store.trustAnswer = answer
	store.mu.Unlock()
}

type serverTrustResultV1 struct {
	SchemaVersion uint32 `json:"schema_version"`
	Answered      bool   `json:"answered"` // false once the prompt is no longer pending
}

func (server *Server) serveServerTrust(reply responseWriter, raw json.RawMessage) error {
	var params struct {
		ID      *uint64 `json:"id"`
		Trusted *bool   `json:"trusted"`
	}
	decoder := json.NewDecoder(bytes.NewReader(raw))
	decoder.DisallowUnknownFields()
	if len(raw) == 0 || decoder.Decode(&params) != nil || params.ID == nil || params.Trusted == nil {
		return reply.invalid()
	}
	server.store.mu.RLock()
	answer := server.store.trustAnswer
	server.store.mu.RUnlock()
	answered := answer != nil && answer(*params.ID, *params.Trusted)
	return reply.ok(serverTrustResultV1{SchemaVersion: bridgecontract.ControlSchemaVersion, Answered: answered})
}

func (server *Server) serveService(conn net.Conn, id uint64, method string, raw json.RawMessage) error {
	reply := responseWriter{server: server, conn: conn, id: id}

	if method == methodServerTrust {
		return server.serveServerTrust(reply, raw)
	}
	switch method {
	case methodAccountStatus, methodEvents:
		if len(raw) != 0 {
			return reply.invalid()
		}
		if method == methodEvents {
			return reply.ok(server.store.Events())
		}
		return reply.ok(accountResultV1{SchemaVersion: bridgecontract.ControlSchemaVersion, Account: server.store.Auth()})
	}
	services := server.launcherServices()
	if services == nil {
		return reply.fail(codeServicesDisabled, "Launcher services unavailable")
	}
	ctx, cancel := context.WithTimeout(context.Background(), serviceCallTimeout)
	defer cancel()
	failService := func(err error) error {
		switch {
		case errors.Is(err, ErrSignedOut):
			return reply.fail(codeSignedOut, "Not signed in")
		case errors.Is(err, ErrInvalidTarget):
			return reply.fail(codeInvalidTarget, "Invalid target")
		}
		server.logServiceFailure(method, err)
		return reply.fail(codeServiceFailed, "Service unavailable")
	}
	switch method {
	case methodRealmMembership:
		result, err := server.serveRealmMembership(conn, raw, services)
		if errors.Is(err, errInvalidParams) {
			return reply.invalid()
		}
		if errors.Is(err, errMembershipUnavailable) {
			return reply.fail(codeServicesDisabled, "Realm membership unavailable")
		}
		if err != nil {
			return failService(err)
		}
		return reply.ok(result)
	case methodRealmLeave:
		result, err := serveRealmLeave(ctx, raw, services)
		if errors.Is(err, errInvalidParams) {
			return reply.invalid()
		}
		if errors.Is(err, errMembershipUnavailable) {
			return reply.fail(codeServicesDisabled, "Realm membership unavailable")
		}
		if err != nil {
			return failService(err)
		}
		return reply.ok(result)
	case methodWorldInvites, methodDismissWorldInvite:
		invites, supported := services.(WorldInviteServices)
		if !supported {
			return reply.fail(codeServicesDisabled, "Launcher services unavailable")
		}
		result, err := worldInviteResult(ctx, invites, method, raw)
		if errors.Is(err, errInvalidParams) {
			return reply.invalid()
		}
		if err != nil {
			return failService(err)
		}
		return reply.ok(result)
	case methodRealmsList:
		if len(raw) != 0 {
			return reply.invalid()
		}
		realms, err := services.Realms(ctx)
		if err != nil {
			return failService(err)
		}
		if realms == nil {
			realms = []Realm{}
		}
		return reply.ok(realmsResultV1{SchemaVersion: bridgecontract.ControlSchemaVersion, Realms: realms})
	case methodFriendsList:
		if len(raw) != 0 {
			return reply.invalid()
		}
		friends, err := services.Friends(ctx)
		if err != nil {
			return failService(err)
		}
		if friends == nil {
			friends = []Friend{}
		}
		return reply.ok(friendsResultV1{SchemaVersion: bridgecontract.ControlSchemaVersion, Friends: friends})
	case methodFriendsPeople:
		people, supported := services.(PeopleServices)
		if len(raw) != 0 {
			return reply.invalid()
		}
		if !supported {
			return reply.fail(codeServicesDisabled, "Launcher services unavailable")
		}
		list, err := people.People(ctx)
		if err != nil {
			return failService(err)
		}
		return reply.ok(peopleResult(list))
	case methodLANWorlds:
		lan, supported := services.(LANServices)
		params, valid := decodeLANWorldsParams(raw)
		if !valid {
			return reply.invalid()
		}
		if !supported {
			return reply.fail(codeServicesDisabled, "Launcher services unavailable")
		}
		page, current, err := server.lanListings.page(ctx, lan, params)
		if err != nil {
			return failService(err)
		}
		if !current {
			return reply.invalid()
		}
		return reply.ok(page)
	case methodConnect:
		var params struct {
			Kind  *string `json:"kind"`
			Value *string `json:"value"`
		}
		if !decodeParams(raw, &params) || params.Kind == nil || params.Value == nil {
			return reply.invalid()
		}
		if len(*params.Value) == 0 || len(*params.Value) > maxTargetValueLen {
			return reply.fail(codeInvalidTarget, "Invalid target")
		}
		switch *params.Kind {
		case TargetServer, TargetRealm, TargetFriend, TargetGathering, TargetLAN, TargetWorldInvite:
		default:
			return reply.fail(codeInvalidTarget, "Invalid target")
		}
		if err := services.Connect(ctx, *params.Kind, *params.Value); err != nil {
			return failService(err)
		}
		return reply.ok(emptyResultV1{SchemaVersion: bridgecontract.ControlSchemaVersion})
	case methodSignOut:
		if len(raw) != 0 {
			return reply.invalid()
		}
		if err := services.SignOut(); err != nil {
			return failService(err)
		}
		return reply.ok(accountResultV1{SchemaVersion: bridgecontract.ControlSchemaVersion, Account: server.store.Auth()})
	}
	if isScreenMethod(method) {
		screens, supported := services.(ScreenServices)
		if !supported {
			return reply.fail(codeServicesDisabled, "Launcher services unavailable")
		}
		result, err := screenResult(ctx, screens, method, raw)
		if errors.Is(err, errInvalidParams) {
			return reply.invalid()
		}
		if err != nil {
			return failService(err)
		}
		return reply.ok(result)
	}
	return reply.fail(bridgecontract.RPCMethodNotFound, "Method not found")
}
