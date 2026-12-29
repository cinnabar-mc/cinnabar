package catalog

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math/rand/v2"
	"net"
	"net/http"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	playfab "github.com/df-mc/go-playfab/v2/catalog"
	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/sandertv/gophertunnel/minecraft/service"
	"github.com/sandertv/gophertunnel/minecraft/service/gatherings"
	"github.com/sandertv/gophertunnel/minecraft/service/layout"
)

const (
	groupFeatured = "featured"
	groupCreator  = "creator"

	// serversTabParameter is the service configuration parameter naming the Servers tab's layout.
	serversTabParameter = "mc-servers-tab-layout-id"
	// companionGrace bounds the wait for the second Servers tab source once the first has finished.
	companionGrace = 10 * time.Second
	// maxDetailPages bounds the detail layouts one load requests.
	maxDetailPages = 4
)

// ErrServersPartial marks a Servers tab list that is the current result, even when empty, although part
// of it failed to load. Any other error comes without a result.
var ErrServersPartial = errors.New("servers partially unavailable")

// FeaturedServers loads the Servers tab: the layout service's sections, detailed from the gatherings
// discovery blob. When only one source answers, its list is returned beside ErrServersPartial.
func FeaturedServers(ctx context.Context, account *authcache.Account) ([]FeaturedServer, error) {
	if account == nil {
		return nil, errNoAccount
	}
	discovery, err := service.Default(ctx)
	if err != nil {
		return nil, fmt.Errorf("discover services: %w", err)
	}
	return serversTab(ctx, discovery, account, nil)
}

// serversTab loads both sources concurrently and merges them; a nil httpClient uses the default.
func serversTab(ctx context.Context, discovery *service.Discovery, tokens service.TokenSource, httpClient *http.Client) ([]FeaturedServer, error) {
	var (
		layouts            *layout.Client
		tab                *layout.Layout
		entries            []discoveryEntry
		layoutErr, blobErr error
		sources            sync.WaitGroup
	)
	// Both sources need the token, so a slow sign-in must not count against companionGrace.
	token, err := tokens.ServiceToken(ctx)
	if err != nil {
		return nil, fmt.Errorf("request service token: %w", err)
	}
	httpClient = httpsOnly(httpClient)
	loading, cancel := context.WithCancel(ctx)
	defer cancel()
	sources.Go(func() {
		layouts, tab, layoutErr = loadServersLayout(loading, discovery, tokens, httpClient, serversTabLayoutID(token))
		time.AfterFunc(companionGrace, cancel)
	})
	sources.Go(func() {
		entries, blobErr = loadDiscoveryEntries(loading, discovery, tokens, httpClient)
		time.AfterFunc(companionGrace, cancel)
	})
	sources.Wait()
	if blobErr != nil {
		blobErr = fmt.Errorf("load server discovery: %w", blobErr)
	}
	var rows []layoutRow
	excluded := false // the layout answered, and everything it lists is non-public
	if layoutErr == nil {
		var private map[string]bool
		rows, private = layoutRows(tab)
		// What the layout marks non-public stays hidden, even when the blob supplies the whole list.
		entries = slices.DeleteFunc(entries, func(entry discoveryEntry) bool { return private[entry.server.Address] })
		if len(rows) == 0 {
			excluded = len(private) > 0
			layoutErr = errors.New("layout lists no public experience")
		}
	}
	if layoutErr != nil {
		layoutErr = fmt.Errorf("load Servers tab layout: %w", layoutErr)
		servers := shuffleCreators(publicServers(entries))
		if len(servers) == 0 && !excluded {
			return nil, errors.Join(layoutErr, blobErr)
		}
		return servers, partialServers(layoutErr, blobErr)
	}
	servers, detailErr := mergeServers(ctx, layouts, rows, entries)
	return servers, partialServers(blobErr, detailErr)
}

// partialServers joins failures that leave a usable list under ErrServersPartial, or returns nil.
func partialServers(failures ...error) error {
	if err := errors.Join(failures...); err != nil {
		return fmt.Errorf("%w: %w", ErrServersPartial, err)
	}
	return nil
}

// httpsOnly returns a copy of client, or of the default client when nil, that follows no redirect off
// https, because Go keeps the service token's header on a same-host redirect.
func httpsOnly(client *http.Client) *http.Client {
	if client == nil {
		client = http.DefaultClient
	}
	scoped := *client
	next := scoped.CheckRedirect
	scoped.CheckRedirect = func(request *http.Request, via []*http.Request) error {
		if request.URL.Scheme != "https" {
			return http.ErrUseLastResponse // an error here would be retried as a network failure
		}
		if next != nil {
			return next(request, via)
		}
		if len(via) >= 10 {
			return errors.New("stopped after 10 redirects")
		}
		return nil
	}
	return &scoped
}

// serversTabLayoutID returns the layout the token's service configuration names for the Servers tab.
func serversTabLayoutID(token *service.Token) string {
	if id := strings.TrimSpace(token.Configuration["minecraft"].Parameters[serversTabParameter]); id != "" {
		return id
	}
	return layout.ServerTab
}

// loadServersLayout loads the layout id and returns the client its detail layouts load through.
func loadServersLayout(ctx context.Context, discovery *service.Discovery, tokens service.TokenSource, httpClient *http.Client, id string) (*layout.Client, *layout.Layout, error) {
	env := &layout.Environment{HTTPClient: httpClient}
	if err := discovery.Environment(env); err != nil {
		return nil, nil, fmt.Errorf("resolve layout service: %w", err)
	}
	if env.ServiceURI.Scheme != "https" || env.ServiceURI.Host == "" || env.ServiceURI.User != nil {
		return nil, nil, errors.New("layout service must be an absolute https URL") // requests carry the service token
	}
	client := env.New(tokens)
	tab, err := client.Layout(ctx, id)
	return client, tab, err
}

// loadDiscoveryEntries loads the gatherings discovery blob.
func loadDiscoveryEntries(ctx context.Context, discovery *service.Discovery, tokens service.TokenSource, httpClient *http.Client) ([]discoveryEntry, error) {
	env := &gatherings.Environment{HTTPClient: httpClient}
	if err := discovery.Environment(env); err != nil {
		return nil, fmt.Errorf("resolve gatherings service: %w", err)
	}
	result, err := env.New(tokens).SearchItems(ctx, playfab.SearchFilter{})
	if err != nil {
		return nil, err
	}
	return discoveryEntries(result.Items), nil
}

// layoutRow is a server the layout lists, with what completes it when the discovery blob cannot.
type layoutRow struct {
	server FeaturedServer
	page   layout.Link
	wide   Image // screen-shaped art, a last resort for the 10:3 banner
}

// detailLayoutID returns the layout a link names when the layout client accepts its id.
func detailLayoutID(link layout.Link) (string, bool) {
	id, linked := link.LayoutID()
	return id, linked && !strings.ContainsAny(id, "/?#")
}

// complete fills what row leaves empty from other, a duplicate listing of the same experience.
func (row *layoutRow) complete(other layoutRow) {
	row.server.complete(other.server)
	if _, linked := detailLayoutID(row.page); !linked {
		row.page = other.page
	}
	if row.wide.URL == "" {
		row.wide = other.wide
	}
}

// layoutRows returns the layout's public experiences once each, featured sections first, and the
// addresses it only lists as non-public.
func layoutRows(tab *layout.Layout) (rows []layoutRow, private map[string]bool) {
	private = map[string]bool{}
	listed := map[string]int{}
	for _, group := range []string{groupFeatured, groupCreator} {
		for _, fab := range tab.Body.Fabs {
			section := fabGroup(fab)
			for _, experience := range fabExperiences(fab) {
				if experience.ID == uuid.Nil {
					continue
				}
				if !strings.EqualFold(experience.Mode, "Public") {
					if experience.Mode != "" { // a missing mode says nothing, so the blob may still list it
						private[GatheringTargetPrefix+experience.ID.String()] = true
					}
					continue
				}
				if section != group {
					continue
				}
				row := newLayoutRow(group, experience)
				if index, seen := listed[row.server.Address]; seen {
					rows[index].complete(row)
				} else {
					listed[row.server.Address] = len(rows)
					rows = append(rows, row)
				}
			}
		}
	}
	rows = slices.DeleteFunc(rows, func(row layoutRow) bool { return row.server.Name == "" })
	for _, row := range rows {
		delete(private, row.server.Address)
	}
	return rows, private
}

// fabGroup returns the group a fab's experiences are listed under, or "" for one that is not a
// public section.
func fabGroup(fab layout.Fab) string {
	switch {
	case fab.Variant == "continue-playing", fab.Variant == "internal-servers":
		return ""
	case fab.Type == layout.FabExperience, strings.HasPrefix(fab.Variant, "hero"), strings.HasPrefix(fab.Variant, "feature"):
		return groupFeatured
	}
	return groupCreator
}

func fabExperiences(fab layout.Fab) []layout.Experience {
	var experiences []layout.Experience
	if fab.Experience != nil {
		experiences = append(experiences, *fab.Experience)
	}
	if fab.PagedExperiences != nil {
		experiences = append(experiences, fab.PagedExperiences.Experiences...)
	}
	return experiences
}

func newLayoutRow(group string, experience layout.Experience) layoutRow {
	name := strings.TrimSpace(experience.Title.Value)
	if name == "" {
		name = strings.TrimSpace(experience.CreatorName)
	}
	return layoutRow{
		server: FeaturedServer{
			Name: name, Group: group, Address: GatheringTargetPrefix + experience.ID.String(),
			Caption: strings.TrimSpace(experience.Listing.MOTD.Value), Description: strings.TrimSpace(experience.Description.Value),
			Logo: layoutImage(experience.LogoImage, experience.Listing.DisplayImage), Screenshots: []Image{}, Games: layoutGames(experience.Activities),
		},
		page: experience.LinksTo,
		wide: layoutImage(experience.BackgroundImage),
	}
}

// layoutImage returns the first image with a usable address, at its largest usable size.
func layoutImage(images ...layout.Image) Image {
	for _, image := range images {
		for _, size := range []*layout.ImageURL{image.Full, image.Half, image.Quarter} {
			if size != nil && validArtworkURL(size.URL) {
				return Image{URL: size.URL}
			}
		}
	}
	return Image{}
}

func layoutGames(activities []layout.Activity) []Game {
	games := []Game{}
	for _, activity := range activities {
		game := Game{
			Title: strings.TrimSpace(activity.Title.Value), Subtitle: strings.TrimSpace(activity.Subtitle.Value),
			Description: strings.TrimSpace(activity.Description.Value), Image: layoutImage(activity.Image),
		}
		if game.Title != "" || game.Subtitle != "" {
			games = append(games, game)
		}
	}
	return games
}

// complete fills what server leaves empty from other, a second description of the same experience.
func (server *FeaturedServer) complete(other FeaturedServer) {
	if server.Name == "" {
		server.Name = other.Name
	}
	if server.Caption == "" {
		server.Caption = other.Caption
	}
	if server.Description == "" {
		server.Description = other.Description
	}
	if server.NewsTitle == "" && server.News == "" {
		server.NewsTitle, server.News = other.NewsTitle, other.News
	}
	if server.Logo.URL == "" {
		server.Logo = other.Logo
	}
	if server.Background.URL == "" {
		server.Background = other.Background
	}
	if len(server.Screenshots) == 0 {
		server.Screenshots = other.Screenshots
	}
	if len(server.Games) == 0 {
		server.Games = other.Games
	}
}

// mergeServers completes the layout's rows from the discovery entries, then from their own pages, and
// appends the public servers only the entries list. The error reports pages that failed to load.
func mergeServers(ctx context.Context, layouts *layout.Client, rows []layoutRow, entries []discoveryEntry) ([]FeaturedServer, error) {
	// A development entry's text and art are placeholders, even for an experience the layout lists.
	details := make(map[string]discoveryEntry, len(entries))
	for _, entry := range entries {
		if !entry.nonPublic {
			details[entry.server.Address] = entry
		}
	}
	listed := make(map[string]bool, len(rows))
	for i := range rows {
		server := &rows[i].server
		listed[server.Address] = true
		if entry, found := details[server.Address]; found {
			if entry.icon.URL != "" {
				server.Logo = entry.icon // the row draws a square; the layout's art is wide
			}
			server.complete(entry.server)
		}
	}
	err := loadDetailPages(ctx, layouts, rows)
	servers := make([]FeaturedServer, 0, len(rows)+len(entries))
	for _, row := range rows {
		if row.server.Background.URL == "" {
			row.server.Background = row.wide
		}
		row.server.thumbnailURL = row.server.Logo.URL
		servers = append(servers, row.server)
	}
	for _, server := range publicServers(entries) {
		if !listed[server.Address] {
			server.Group = groupCreator
			servers = append(servers, server)
		}
	}
	return servers, err
}

// loadDetailPages completes the first maxDetailPages rows still missing a description or banner.
func loadDetailPages(ctx context.Context, layouts *layout.Client, rows []layoutRow) error {
	ctx, cancel := context.WithTimeout(ctx, companionGrace)
	defer cancel()
	var (
		pages     sync.WaitGroup
		failures  [maxDetailPages]error
		requested int
	)
	for i := range rows {
		server := &rows[i].server
		id, linked := detailLayoutID(rows[i].page)
		if !linked || server.Description != "" && server.Background.URL != "" {
			continue
		}
		if requested == maxDetailPages {
			break
		}
		failure := &failures[requested]
		requested++
		pages.Go(func() {
			details, err := layouts.Layout(ctx, id)
			if err != nil {
				*failure = fmt.Errorf("load server details: %w", err)
				return
			}
			page := details.ExperiencePage()
			if page == nil {
				return
			}
			other := FeaturedServer{
				Description: strings.TrimSpace(page.Description.Value), Background: layoutImage(page.Banner),
				Screenshots: []Image{}, Games: layoutGames(page.Activities),
			}
			if page.News != nil {
				other.NewsTitle, other.News = strings.TrimSpace(page.News.Title.Value), strings.TrimSpace(page.News.Description.Value)
			}
			server.complete(other)
		})
	}
	pages.Wait()
	return errors.Join(failures[:]...)
}

// Marker words match whole words, so "FarmIt! Beta" or "Devil's Island" stay listed. A description
// needs the noun too, because public servers use words such as "test" in prose.
var (
	nonPublicName        = regexp.MustCompile(`(?i)\b(dev|development|internal|qa|staging|test)\b`)
	nonPublicDescription = regexp.MustCompile(`(?i)\b(dev|development|internal|qa|staging|test)\s+(build|entry point|environment|experience|server)\b`)
)

// nonPublicListing reports whether a discovery entry says it is a development or test listing; the
// blob has no field for it.
func nonPublicListing(name, description string) bool {
	return nonPublicName.MatchString(name) || nonPublicDescription.MatchString(description)
}

// publicServers returns the entries players may see.
func publicServers(entries []discoveryEntry) []FeaturedServer {
	servers := make([]FeaturedServer, 0, len(entries))
	for _, entry := range entries {
		if !entry.nonPublic {
			servers = append(servers, entry.server)
		}
	}
	return servers
}

// shuffleCreators randomizes the unranked servers, which follow the ranked ones.
func shuffleCreators(servers []FeaturedServer) []FeaturedServer {
	firstCreator := 0
	for firstCreator < len(servers) && servers[firstCreator].Group == groupFeatured {
		firstCreator++
	}
	creators := servers[firstCreator:]
	rand.Shuffle(len(creators), func(i, j int) { creators[i], creators[j] = creators[j], creators[i] })
	return servers
}

// discoveryEntry is one server of the gatherings discovery blob.
type discoveryEntry struct {
	server    FeaturedServer
	icon      Image // the square icon alone; server.Logo may be a wide thumbnail
	rank      *int
	nonPublic bool
}

type serverProperties struct {
	ExperienceID string                     `json:"experienceId"`
	Host         string                     `json:"url"`
	Port         uint16                     `json:"port"`
	Rank         *int                       `json:"rank"`
	NewsTitle    string                     `json:"newsTitle"`
	News         string                     `json:"news"`
	Games        []gatherings.AvailableGame `json:"availableGames"`
}

// Rank presence determines the group; zero is a valid rank. Ranked entries precede creators.
func discoveryEntries(items []playfab.Item) []discoveryEntry {
	entries := make([]discoveryEntry, 0, len(items))
	seen := make(map[string]bool, len(items))
	for _, item := range items {
		if item.Hidden || item.ContentType != "3PP_V2.0" {
			continue
		}
		var props serverProperties
		if json.Unmarshal(item.DisplayProperties, &props) != nil {
			continue
		}
		// The experience wins over the published address, as in vanilla's Servers tab.
		address := ""
		if id, err := uuid.Parse(props.ExperienceID); err == nil && id != uuid.Nil {
			address = GatheringTargetPrefix + id.String()
		} else if host := strings.TrimSpace(props.Host); host != "" && props.Port != 0 {
			address = net.JoinHostPort(host, strconv.Itoa(int(props.Port)))
		}
		if address == "" || seen[address] {
			continue
		}
		group := groupCreator
		if props.Rank != nil {
			group = groupFeatured
		}
		server := FeaturedServer{
			Name: localizedServerText(item.Title), Group: group, Address: address,
			Description: localizedServerText(item.Description),
			NewsTitle:   strings.TrimSpace(props.NewsTitle), News: strings.TrimSpace(props.News),
			Logo: serverImage(item.Images, "Icon", "Thumbnail"), Background: serverImage(item.Images, "Banner"),
			Screenshots: []Image{}, Games: []Game{},
		}
		if server.Name == "" {
			continue
		}
		seen[address] = true
		server.thumbnailURL = server.Logo.URL
		for _, image := range item.Images {
			if strings.EqualFold(image.Tag, "screenshot") && validArtworkURL(image.URL) {
				server.Screenshots = append(server.Screenshots, Image{URL: image.URL})
			}
		}
		for _, game := range props.Games {
			if strings.TrimSpace(game.Title) != "" || strings.TrimSpace(game.Subtitle) != "" {
				server.Games = append(server.Games, Game{
					Title: strings.TrimSpace(game.Title), Subtitle: strings.TrimSpace(game.Subtitle),
					Description: strings.TrimSpace(game.Description), Image: serverImage(item.Images, game.ImageTag),
				})
			}
		}
		entries = append(entries, discoveryEntry{
			server: server, icon: serverImage(item.Images, "Icon"), rank: props.Rank,
			nonPublic: nonPublicListing(server.Name, server.Description),
		})
	}
	slices.SortStableFunc(entries, func(a, b discoveryEntry) int {
		if a.rank == nil && b.rank == nil {
			return 0
		}
		if a.rank == nil {
			return 1
		}
		if b.rank == nil {
			return -1
		}
		if *a.rank > *b.rank {
			return -1
		}
		if *a.rank < *b.rank {
			return 1
		}
		return 0
	})
	return entries
}

func localizedServerText(text playfab.Dictionary[string]) string {
	for _, locale := range []string{"en-US", "en_US", "NEUTRAL", "neutral"} {
		if value := strings.TrimSpace(text[locale]); value != "" {
			return value
		}
	}
	return ""
}

// Artwork tags select their role independently of the service's image type.
func serverImage(images []playfab.Image, tags ...string) Image {
	for _, tag := range tags {
		for _, image := range images {
			if tag != "" && strings.EqualFold(image.Tag, tag) && validArtworkURL(image.URL) {
				return Image{URL: image.URL}
			}
		}
	}
	return Image{}
}
