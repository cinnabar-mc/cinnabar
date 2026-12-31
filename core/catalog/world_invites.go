package catalog

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"maps"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/df-mc/go-xsapi/v2"
	"github.com/df-mc/go-xsapi/v2/notification"
	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/sandertv/gophertunnel/minecraft/auth"
	"github.com/sandertv/gophertunnel/minecraft/p2p"
)

// MaxWorldInvites bounds the invites one listing returns, newest first.
const MaxWorldInvites = 50

// worldInviteIDSize is the hash bytes an invite's ID keeps, two hex digits each.
const worldInviteIDSize = 8

// ErrWorldInviteUnavailable means an invite expired or was withdrawn or dismissed.
var ErrWorldInviteUnavailable = errors.New("catalog: that world invite is no longer available")

// bedrockTitles are Bedrock's Xbox title IDs: those with a sign-in config, then Xbox consoles and
// the other editions, which have none.
var bedrockTitles = []string{
	strconv.FormatInt(int64(auth.AndroidConfig.TitleID), 10),
	strconv.FormatInt(int64(auth.IOSConfig.TitleID), 10),
	strconv.FormatInt(int64(auth.Win32Config.TitleID), 10),
	strconv.FormatInt(int64(auth.NintendoConfig.TitleID), 10),
	strconv.FormatInt(int64(auth.PlayStationConfig.TitleID), 10),
	"1828326430", "1944307183", "1909043648", "1916611344", "1835298427", "1834660005",
}

// ListWorldInvites lists the account's pending Bedrock invites, newest first and one per sender.
func ListWorldInvites(ctx context.Context, account *authcache.Account) ([]bridgecontract.WorldInvite, error) {
	xbl, err := XboxClient(ctx, account)
	if err != nil {
		return nil, err
	}
	defer xbl.Close()
	return sharedWorldInvites.list(ctx, account, xbl)
}

// DismissWorldInvite hides the invite and any older one from its sender, here and on Xbox. They stay
// hidden here even when Xbox cannot be reached.
func DismissWorldInvite(ctx context.Context, account *authcache.Account, id string) error {
	if !ValidWorldInviteID(id) {
		return ErrWorldInviteUnavailable
	}
	xbl, err := XboxClient(ctx, account)
	if err != nil {
		if account != nil {
			sharedWorldInvites.adopt(account)
			sharedWorldInvites.retire(account, id)
		}
		return err
	}
	defer xbl.Close()
	return sharedWorldInvites.dismiss(ctx, account, xbl, id)
}

// JoinWorldInvite joins the invited world's session; no error it returns names the private handle.
func JoinWorldInvite(ctx context.Context, account *authcache.Account, xbl *xsapi.Client, id string) (*p2p.Session, error) {
	handle, err := sharedWorldInvites.handle(ctx, account, xbl, id)
	if err != nil {
		return nil, err
	}
	session, err := p2p.NewClient(xbl).Join(ctx, handle)
	if err != nil {
		return nil, hideHandle(err, handle)
	}
	return session, nil
}

// ValidWorldInviteID reports whether id has the form this package gives invites.
func ValidWorldInviteID(id string) bool {
	raw, err := hex.DecodeString(id)
	return err == nil && len(raw) == worldInviteIDSize && id == strings.ToLower(id)
}

// WorldInviteID names a handle for one account. It is a one-way hash, so every core derives the
// same ID and none reveals the handle.
func WorldInviteID(xuid string, handle uuid.UUID) string {
	sum := sha256.Sum256([]byte("cinnabar world invite\x00" + xuid + "\x00" + handle.String()))
	return hex.EncodeToString(sum[:worldInviteIDSize])
}

// hiddenHandleError matches err's sentinels but offers no way to its text, which names the handle.
type hiddenHandleError struct {
	err     error
	message string
}

func (e *hiddenHandleError) Error() string        { return e.message }
func (e *hiddenHandleError) Is(target error) bool { return errors.Is(e.err, target) }

// hideHandle rewords err without the handle that a failed request's URL carries.
func hideHandle(err error, handle uuid.UUID) error {
	const hidden = "<invite>"
	message := strings.NewReplacer(handle.String(), hidden, strings.ToUpper(handle.String()), hidden).Replace(err.Error())
	return &hiddenHandleError{err: err, message: message}
}

// pendingInvite is one invite of the last inbox read, with what joining and dismissing it need.
type pendingInvite struct {
	wire   bridgecontract.WorldInvite
	handle uuid.UUID
	sent   time.Time
	expiry time.Time
	sender string                   // equal only for invites known to come from one player
	source *notification.GameInvite // one notification can hold several players' invites
}

// inviteSender names who sent the invite with this ID: by XUID, else by a gamertag Xbox keeps unique.
// The actor's display name is not one, so an invite with only that stays on its own.
func inviteSender(actor *notification.Actor, id string) string {
	if xuid := strings.TrimSpace(actor.ID); xuid != "" {
		return "xuid:" + xuid
	}
	for _, tag := range []string{actor.ClassicGamerTag, actor.UniqueModernGamerTag} {
		if tag = strings.TrimSpace(tag); tag != "" {
			return "tag:" + strings.ToLower(tag)
		}
	}
	return "id:" + id
}

func expired(expiry, now time.Time) bool { return !expiry.IsZero() && !expiry.After(now) }

var sharedWorldInvites worldInvites

// worldInvites keeps the invites of the account the core last served; a core serves one account at
// a time.
type worldInvites struct {
	mu        sync.Mutex
	account   *authcache.Account
	pending   []pendingInvite
	read      time.Time            // when the inbox was asked for pending
	dismissed map[string]time.Time // by ID until the expiry; Xbox can still list one just dismissed
}

// adopt drops another account's invites.
func (w *worldInvites) adopt(account *authcache.Account) {
	w.mu.Lock()
	defer w.mu.Unlock()
	if w.account != account {
		w.account, w.pending, w.read, w.dismissed = account, nil, time.Time{}, nil
	}
}

// refresh reads the inbox, keeping the result only while account is still the one served.
func (w *worldInvites) refresh(ctx context.Context, account *authcache.Account, xbl *xsapi.Client) error {
	now := time.Now()
	inbox, err := xbl.Notification().Inbox(ctx, notification.InboxFilter{
		MaxActions:             MaxWorldInvites, // the default of 5 hides the sixth player in a notification
		SubscriptionCategories: []string{notification.SubscriptionCategoryMultiplayer},
		SubscriptionTypes:      []string{notification.SubscriptionTypeGameInvite},
	})
	if err != nil {
		return fmt.Errorf("list world invites: %w", err)
	}
	pending := pendingInvites(inbox, xbl.UserInfo().XUID, now)
	w.mu.Lock()
	defer w.mu.Unlock()
	if w.account != account {
		return errNoAccount
	}
	w.pending, w.read = pending, now
	maps.DeleteFunc(w.dismissed, func(_ string, expiry time.Time) bool { return expired(expiry, now) })
	return nil
}

func (w *worldInvites) list(ctx context.Context, account *authcache.Account, xbl *xsapi.Client) ([]bridgecontract.WorldInvite, error) {
	w.adopt(account)
	if err := w.refresh(ctx, account, xbl); err != nil {
		return nil, err
	}
	w.mu.Lock()
	defer w.mu.Unlock()
	if w.account != account {
		return nil, errNoAccount
	}
	invites := []bridgecontract.WorldInvite{}
	senders := make(map[string]bool)
	for i := range w.pending {
		invite := &w.pending[i]
		if _, gone := w.dismissed[invite.wire.ID]; gone || senders[invite.sender] {
			continue
		}
		senders[invite.sender] = true
		if invites = append(invites, invite.wire); len(invites) == MaxWorldInvites {
			break
		}
	}
	return invites, nil
}

// handle returns a live invite's handle, reading the inbox only when the last read lacks it.
func (w *worldInvites) handle(ctx context.Context, account *authcache.Account, xbl *xsapi.Client, id string) (uuid.UUID, error) {
	if !ValidWorldInviteID(id) {
		return uuid.Nil, ErrWorldInviteUnavailable
	}
	w.adopt(account)
	if handle, ok := w.find(account, id, time.Now()); ok {
		return handle, nil
	}
	if err := w.refresh(ctx, account, xbl); err != nil {
		return uuid.Nil, err
	}
	if handle, ok := w.find(account, id, time.Now()); ok {
		return handle, nil
	}
	return uuid.Nil, ErrWorldInviteUnavailable
}

func (w *worldInvites) find(account *authcache.Account, id string, now time.Time) (uuid.UUID, bool) {
	w.mu.Lock()
	defer w.mu.Unlock()
	if _, gone := w.dismissed[id]; gone || w.account != account {
		return uuid.Nil, false
	}
	for i := range w.pending {
		if invite := &w.pending[i]; invite.wire.ID == id && !expired(invite.expiry, now) {
			return invite.handle, true
		}
	}
	return uuid.Nil, false
}

// dismiss hides the invite here even when Xbox cannot be told.
func (w *worldInvites) dismiss(ctx context.Context, account *authcache.Account, xbl *xsapi.Client, id string) error {
	w.adopt(account)
	err := w.refresh(ctx, account, xbl) // Xbox deletes a whole notification, so its other invites must be known.
	notifications, read := w.retire(account, id)
	if err != nil {
		return err
	}
	var failed error
	for _, source := range notifications {
		// Stamped with the read, so an invite that arrived since is not deleted unseen.
		err := xbl.Notification().Update(ctx, []notification.Notification{source}, notification.UpdateTypeLastDeleted, read)
		if err != nil {
			failed = errors.Join(failed, fmt.Errorf("dismiss world invite: %w", err))
		}
	}
	return failed
}

// retire marks the invite and its sender's older ones dismissed. It returns the notifications left
// without another player's live invite, which are safe to delete, and when they were read.
func (w *worldInvites) retire(account *authcache.Account, id string) (sources []*notification.GameInvite, read time.Time) {
	w.mu.Lock()
	defer w.mu.Unlock()
	if w.account != account {
		return nil, time.Time{}
	}
	if w.dismissed == nil {
		w.dismissed = make(map[string]time.Time)
	}
	at := slices.IndexFunc(w.pending, func(p pendingInvite) bool { return p.wire.ID == id })
	if at < 0 {
		w.dismissed[id] = time.Time{}
		return nil, time.Time{}
	}
	for i := at; i < len(w.pending); i++ {
		if invite := &w.pending[i]; invite.sender == w.pending[at].sender {
			w.dismissed[invite.wire.ID] = invite.expiry
			if !slices.Contains(sources, invite.source) {
				sources = append(sources, invite.source)
			}
		}
	}
	return slices.DeleteFunc(sources, func(source *notification.GameInvite) bool {
		return source.OtherActionCount > 0 || slices.ContainsFunc(w.pending, func(p pendingInvite) bool {
			_, gone := w.dismissed[p.wire.ID]
			return p.source == source && !gone
		})
	}), w.read
}

// pendingInvites returns the inbox's live Bedrock invites, newest first and one per handle.
func pendingInvites(inbox []notification.Notification, xuid string, now time.Time) []pendingInvite {
	var pending []pendingInvite
	for _, item := range inbox {
		game, ok := item.(*notification.GameInvite)
		if !ok {
			continue
		}
		for i := range game.Actions {
			action := &game.Actions[i]
			launch := &action.LaunchInfo
			if launch.HandleID == uuid.Nil || expired(launch.ExpirationTime, now) || !bedrockInvite(&game.Options, launch) {
				continue
			}
			id := WorldInviteID(xuid, launch.HandleID)
			invite := pendingInvite{
				wire: bridgecontract.WorldInvite{
					ID:   id,
					XUID: strings.TrimSpace(action.Actor.ID),
					Gamertag: displayName(action.Actor.ClassicGamerTag, action.Actor.UniqueModernGamerTag,
						action.Actor.Name, "Xbox player"),
				},
				handle: launch.HandleID, sent: action.Timestamp, expiry: launch.ExpirationTime,
				sender: inviteSender(&action.Actor, id), source: game,
			}
			if seconds := launch.ExpirationTime.Unix(); !launch.ExpirationTime.IsZero() && seconds > 0 {
				invite.wire.ExpiresAt = uint64(seconds)
			}
			pending = append(pending, invite)
		}
	}
	slices.SortStableFunc(pending, func(a, b pendingInvite) int { return b.sent.Compare(a.sent) })
	seen := make(map[uuid.UUID]bool, len(pending))
	return slices.DeleteFunc(pending, func(p pendingInvite) bool {
		repeated := seen[p.handle]
		seen[p.handle] = true
		return repeated
	})
}

// bedrockInvite requires an invite to name a Bedrock title. The inbox holds invites to every game,
// and a Bedrock one names the title of whichever platform it concerns.
func bedrockInvite(options *notification.GameInviteOptions, launch *notification.GameInviteLaunchInfo) bool {
	if slices.Contains(bedrockTitles, options.Location.ID) {
		return true
	}
	for _, game := range launch.GameTypes {
		if slices.Contains(bedrockTitles, game.TitleID) {
			return true
		}
	}
	return false
}
