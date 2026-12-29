package catalog

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"slices"
	"strings"
	"sync"
	"testing"
	"testing/synctest"
	"time"

	playfab "github.com/df-mc/go-playfab/v2/catalog"
	"github.com/sandertv/gophertunnel/minecraft/service"
	"github.com/sandertv/gophertunnel/minecraft/service/layout"
)

func TestDiscoveryKeepsBothGroupsAndCompleteArtworkRoles(t *testing.T) {
	const fixture = `[
 {"ContentType":"3PP_V2.0","Title":{"NEUTRAL":"Creator"},"Description":{"NEUTRAL":"Full description"},
  "DisplayProperties":{"url":"play.example.test","port":19132,"experienceId":"a26af7a2-ed3b-473d-8d1c-a5b4733b85bd","newsTitle":"Update","news":"News body","availableGames":[{"title":"Build","description":"Protect a base","imageTag":"Base"}]},
  "Images":[{"Tag":"Thumbnail","Url":"https://cdn.example.test/thumb.png"},{"Tag":"Icon","Type":"Screenshot","Url":"https://cdn.example.test/icon.png"},{"Tag":"Banner","Url":"https://cdn.example.test/banner.png"},{"Tag":"Base","Url":"https://cdn.example.test/base.png"}]},
 {"ContentType":"3PP_V2.0","Title":{"en-US":"Ranked"},"DisplayProperties":{"experienceId":"b7f5596c-e811-49ec-b318-80ff3c435d1d","rank":35}},
 {"ContentType":"3PP_V2.0","Title":{"NEUTRAL":"Zero"},"DisplayProperties":{"experienceId":"81ac183c-1d09-44a2-b0b5-78abaf8c9877","rank":0}},
 {"ContentType":"3PP_V2.0","Title":{"NEUTRAL":"Duplicate"},"DisplayProperties":{"experienceId":"a26af7a2-ed3b-473d-8d1c-a5b4733b85bd"}},
 {"ContentType":"3PP_V2.0","Title":{"NEUTRAL":"Address only"},"DisplayProperties":{"url":"other.example.test","port":19133}},
 {"ContentType":"3PP_V2.0","Title":{"NEUTRAL":"Broken"},"DisplayProperties":{"experienceId":"bad"}},
 {"ContentType":"Other","Title":{"NEUTRAL":"Unrelated"},"DisplayProperties":{"url":"other.test","port":19132}}
 ]`
	var items []playfab.Item
	if err := json.Unmarshal([]byte(fixture), &items); err != nil {
		t.Fatal(err)
	}
	servers := publicServers(discoveryEntries(items))
	if len(servers) != 4 {
		t.Fatalf("servers = %+v", servers)
	}
	if servers[0].Name != "Ranked" || servers[1].Name != "Zero" || servers[1].Group != "featured" || servers[2].Group != "creator" || servers[3].Name != "Address only" {
		t.Fatalf("groups and ranks = %+v", servers)
	}
	creator := servers[2]
	if creator.Address != GatheringTargetPrefix+"a26af7a2-ed3b-473d-8d1c-a5b4733b85bd" || creator.Caption != "" || creator.Description != "Full description" || creator.News != "News body" {
		t.Fatalf("creator = %+v", creator)
	}
	if creator.Logo.URL != "https://cdn.example.test/icon.png" || creator.Background.URL != "https://cdn.example.test/banner.png" || creator.Games[0].Image.URL != "https://cdn.example.test/base.png" {
		t.Fatalf("art roles = %+v", creator)
	}
	if servers[0].Address != GatheringTargetPrefix+"b7f5596c-e811-49ec-b318-80ff3c435d1d" {
		t.Fatalf("experience target = %s", servers[0].Address)
	}
	if servers[3].Address != "other.example.test:19133" {
		t.Fatalf("address-only target = %s", servers[3].Address)
	}
}

func TestServerArtworkFallsBackOnlyWithinItsRole(t *testing.T) {
	images := []playfab.Image{{Tag: "Icon", URL: "http://insecure.test/icon"}, {Tag: "Thumbnail", URL: "https://cdn.example.test/thumb"}}
	if got := serverImage(images, "Icon", "Thumbnail"); got.URL != images[1].URL {
		t.Fatalf("logo = %+v", got)
	}
	if got := serverImage(images, "Banner"); got.URL != "" {
		t.Fatalf("a thumbnail became a banner: %+v", got)
	}
}

const (
	arenaID    = "11111111-1111-4111-8111-111111111111"
	builderID  = "22222222-2222-4222-8222-222222222222"
	caveID     = "33333333-3333-4333-8333-333333333333"
	desertID   = "44444444-4444-4444-8444-444444444444"
	emberID    = "55555555-5555-4555-8555-555555555555"
	hiddenID   = "66666666-6666-4666-8666-666666666666"
	resumedID  = "77777777-7777-4777-8777-777777777777"
	blobOnlyID = "88888888-8888-4888-8888-888888888888"
	testID     = "99999999-9999-4999-8999-999999999999"
)

// Synthesized in the live shape: the complete grid precedes the curated sections that repeat it.
const serversTabFixture = `{"result":{"layoutStructure":{"body":{"fabs":[
{"$type":"ExperienceFab","id":"best","variant":"feature-play","experience":{"experienceId":"` + arenaID + `","mode":"Public",
 "title":{"value":"Arena"},"creatorName":"Maker","description":{"value":" Fight. "},
 "logoImage":{"full":{"url":"https://cdn.example.test/arena-logo.png"}},"backgroundImage":{"full":{"url":"https://cdn.example.test/arena-wide.png"}},
 "activities":[{"title":{"value":"Duel"},"subtitle":{"value":"Solo"},"image":{"half":{"url":"https://cdn.example.test/duel.png"}}},{"title":{"value":""}},
  {"title":{"value":"Insecure"},"image":{"full":{"url":"http://insecure.test/x.png"}}}],
 "listing":{"displayImage":{"full":{"url":"https://cdn.example.test/arena.png"}},"motd":{"value":" SNOW "}}}},
{"$type":"TileListFab","id":"season","variant":"tile-grid","pageableTiles":{"tiles":[]}},
{"$type":"ExperienceListFab","id":"all","variant":"grid","pagedExperiences":{"experiences":[
 {"experienceId":"` + desertID + `","mode":"Public","title":{"value":"Desert"},"listing":{"motd":{"value":"Dunes"}}},
 {"experienceId":"` + caveID + `","mode":"Public","title":{"value":"Cave"}},
 {"experienceId":"` + arenaID + `","mode":"Public","title":{"value":"Arena"}},
 {"experienceId":"` + hiddenID + `","mode":"Private","title":{"value":"Hidden"}},
 {"experienceId":"` + builderID + `","mode":"Public","title":{"value":"Builder"},"listing":{"displayImage":{"full":{"url":"https://cdn.example.test/builder.png"}}}}]}},
{"$type":"ExperienceListFab","id":"new","variant":"hero-motd","pagedExperiences":{"experiences":[
 {"experienceId":"` + builderID + `","mode":"Public","title":{"value":"Builder"},"listing":{"displayImage":{"full":{"url":"https://cdn.example.test/builder.png"}},"motd":{"value":"BUILD"}}},
 {"experienceId":"` + caveID + `","mode":"Public","title":{"value":"Cave"}}]}},
{"$type":"ExperienceListFab","id":"resume","variant":"continue-playing","pagedExperiences":{"experiences":[{"experienceId":"` + resumedID + `","mode":"Public","title":{"value":"Resumed"}}]}},
{"$type":"ExperienceListFab","id":"internal","variant":"internal-servers","pagedExperiences":{"experiences":[{"experienceId":"` + emberID + `","mode":"Public","title":{"value":"Ember"}}]}}
]}}}}`

// discoveryItem builds one gatherings entry with a square icon and a banner.
func discoveryItem(id, title, description string) string {
	return `{"ContentType":"3PP_V2.0","Title":{"NEUTRAL":"` + title + `"},"Description":{"NEUTRAL":"` + description + `"},
"DisplayProperties":{"experienceId":"` + id + `","newsTitle":"News ` + title + `","news":"Body","availableGames":[{"title":"Game","imageTag":"g"}]},
"Images":[{"Tag":"Icon","Url":"https://cdn.example.test/` + id + `/icon.png"},{"Tag":"Banner","Url":"https://cdn.example.test/` + id + `/banner.png"},
{"Tag":"screenshot","Url":"https://cdn.example.test/` + id + `/shot.png"},{"Tag":"g","Url":"https://cdn.example.test/` + id + `/game.png"}]}`
}

func discoveryBlob(items ...string) string {
	return `{"data":{"Items":[` + strings.Join(items, ",") + `]}}`
}

// fakeServices answers the Servers tab services by path and records each request.
type fakeServices struct {
	mu        sync.Mutex
	requests  []string
	responses map[string]func(*http.Request) (int, string)
}

const (
	blobPath = "/api/v2.0/discovery/blob/client"
	tabPath  = "/api/v1.0/layout/ServerTab"
)

func answer(status int, body string) func(*http.Request) (int, string) {
	return func(*http.Request) (int, string) { return status, body }
}

func (f *fakeServices) RoundTrip(request *http.Request) (*http.Response, error) {
	f.mu.Lock()
	f.requests = append(f.requests, request.Method+" "+request.URL.Path)
	f.mu.Unlock()
	status, body := http.StatusNotFound, "{}"
	if respond := f.responses[request.URL.Path]; respond != nil {
		status, body = respond(request)
	}
	if err := request.Context().Err(); err != nil {
		return nil, err
	}
	return &http.Response{StatusCode: status, Header: http.Header{"Content-Type": {"application/json"}}, Body: io.NopCloser(strings.NewReader(body)), Request: request}, nil
}

func (f *fakeServices) load(t *testing.T, tokens service.TokenSource) ([]FeaturedServer, error) {
	t.Helper()
	return serversTab(context.Background(), tabDiscovery("https://layout.example.test"), tokens, &http.Client{Transport: f})
}

// tabDiscovery discovers the Servers tab services, with the layout service at layoutURI.
func tabDiscovery(layoutURI string) *service.Discovery {
	return &service.Discovery{ServiceEnvironments: map[string]map[string]json.RawMessage{
		"layout":     {"prod": json.RawMessage(`{"serviceUri":"` + layoutURI + `"}`)},
		"gatherings": {"prod": json.RawMessage(`{"serviceUri":"https://gatherings.example.test"}`)},
	}}
}

func serverNames(servers []FeaturedServer, group string) []string {
	var names []string
	for _, server := range servers {
		if server.Group == group {
			names = append(names, server.Name)
		}
	}
	return names
}

func serverNamed(t *testing.T, servers []FeaturedServer, name string) FeaturedServer {
	t.Helper()
	index := slices.IndexFunc(servers, func(server FeaturedServer) bool { return server.Name == name })
	if index < 0 {
		t.Fatalf("no server %q in %+v", name, servers)
	}
	return servers[index]
}

// The layout's sections decide groups and order; the blob adds only the public servers it alone lists.
func TestServersTabFollowsTheLayoutAndKeepsUnlistedPublicServers(t *testing.T) {
	services := &fakeServices{responses: map[string]func(*http.Request) (int, string){
		tabPath: answer(http.StatusOK, serversTabFixture),
		blobPath: answer(http.StatusOK, discoveryBlob(
			discoveryItem(blobOnlyID, "Unlisted", "Public."), discoveryItem(emberID, "Ember", "Public."),
			discoveryItem(caveID, "Cave Beta", "Dig."), discoveryItem(desertID, "Desert", "Dry."),
			discoveryItem(builderID, "Builder", "Build."), discoveryItem(arenaID, "Arena Dev", "Dev entry point"),
			discoveryItem(hiddenID, "Hidden", "Private."), discoveryItem(testID, "Colosseum", "A Studio Test Experience for us."),
		)),
	}}
	servers, err := services.load(t, fixedTokens{})
	if err != nil {
		t.Fatal(err)
	}
	if got, want := serverNames(servers, "featured"), []string{"Arena", "Builder", "Cave"}; !slices.Equal(got, want) {
		t.Fatalf("featured = %v, want %v", got, want)
	}
	if got, want := serverNames(servers, "creator"), []string{"Desert", "Unlisted", "Ember"}; !slices.Equal(got, want) {
		t.Fatalf("creators = %v, want %v", got, want)
	}
	if servers[0].Address != GatheringTargetPrefix+arenaID || servers[0].Caption != "SNOW" {
		t.Fatalf("first server = %+v", servers[0])
	}
	if len(services.requests) != 2 {
		t.Fatalf("a complete blob still loaded detail layouts: %v", services.requests)
	}
}

// The blob fills what a listing lacks by experience id and never overrides what the layout says.
func TestServersTabHydratesDetailsByExperience(t *testing.T) {
	services := &fakeServices{responses: map[string]func(*http.Request) (int, string){
		tabPath: answer(http.StatusOK, serversTabFixture),
		blobPath: answer(http.StatusOK, discoveryBlob(
			discoveryItem(arenaID, "Arena Dev", "Dev entry point"), discoveryItem(builderID, "Old Builder", " Build. "),
			discoveryItem(caveID, "Cave", "Dig."), discoveryItem(desertID, "Desert", "Dry."),
		)),
	}}
	servers, err := services.load(t, fixedTokens{})
	if err != nil {
		t.Fatal(err)
	}
	art := "https://cdn.example.test/" + builderID
	builder := serverNamed(t, servers, "Builder")
	if builder.Caption != "BUILD" || builder.Description != "Build." || builder.NewsTitle != "News Old Builder" || builder.News != "Body" {
		t.Fatalf("builder text = %+v", builder)
	}
	if builder.Logo.URL != art+"/icon.png" || builder.thumbnailURL != builder.Logo.URL || builder.Background.URL != art+"/banner.png" ||
		len(builder.Screenshots) != 1 || len(builder.Games) != 1 || builder.Games[0].Image.URL != art+"/game.png" {
		t.Fatalf("builder art = %+v", builder)
	}
	arena := serverNamed(t, servers, "Arena")
	if arena.Description != "Fight." || len(arena.Games) != 2 || arena.Games[0].Title != "Duel" ||
		arena.Games[0].Image.URL != "https://cdn.example.test/duel.png" || arena.Games[1].Image.URL != "" {
		t.Fatalf("arena details = %+v", arena)
	}
	if arena.News != "" || len(arena.Screenshots) != 0 || arena.Logo.URL != "https://cdn.example.test/arena-logo.png" ||
		arena.Background.URL != "https://cdn.example.test/arena-wide.png" {
		t.Fatalf("a development entry's placeholders were used: %+v", arena)
	}
}

// Rows the blob cannot describe load their linked page, but never more than the bound.
func TestServersTabLoadsBoundedDetailPages(t *testing.T) {
	var listed []string
	for _, id := range []string{arenaID, builderID, caveID, desertID, emberID, blobOnlyID} {
		listed = append(listed, `{"experienceId":"`+id+`","mode":"Public","title":{"value":"`+id[:1]+`"},"linksTo":{"type":"layout","id":"pdp%3d`+id+`"}}`)
	}
	services := &fakeServices{responses: map[string]func(*http.Request) (int, string){
		tabPath: answer(http.StatusOK, `{"result":{"layoutStructure":{"body":{"fabs":[{"$type":"ExperienceListFab","variant":"grid","pagedExperiences":{"experiences":[`+
			strings.Join(listed, ",")+`]}}]}}}}`),
		blobPath: answer(http.StatusOK, discoveryBlob(discoveryItem(arenaID, "Arena", "Fight."))),
		"/api/v1.0/layout/pdp=" + builderID: answer(http.StatusOK, `{"result":{"layoutStructure":{"body":{"fabs":[{"$type":"ExperiencePdpFab","experiencePdp":{
"description":{"value":"From the page."},"banner":{"full":{"url":"https://cdn.example.test/page.png"}},
"activities":[{"title":{"value":"Raid"}}],"news":{"title":{"value":"Update"},"description":{"value":"Out now"}}}}]}}}}`),
	}}
	servers, err := services.load(t, fixedTokens{})
	if err == nil || len(servers) != 6 {
		t.Fatalf("servers = %+v, err = %v; want every row beside the failed pages", servers, err)
	}
	if page := servers[1]; page.Description != "From the page." || page.Background.URL != "https://cdn.example.test/page.png" ||
		page.NewsTitle != "Update" || page.News != "Out now" || len(page.Games) != 1 {
		t.Fatalf("page details = %+v", page)
	}
	if got := len(services.requests); got != 2+maxDetailPages {
		t.Fatalf("requests = %v", services.requests)
	}
	if slices.Contains(services.requests, "POST /api/v1.0/layout/pdp="+arenaID) {
		t.Fatal("a row the blob describes loaded its page")
	}
}

// Without the blob the layout's own rows are still listed, and the failure is reported.
func TestServersTabListsTheLayoutWithoutTheBlob(t *testing.T) {
	services := &fakeServices{responses: map[string]func(*http.Request) (int, string){tabPath: answer(http.StatusOK, serversTabFixture)}}
	servers, err := services.load(t, fixedTokens{})
	if err == nil {
		t.Fatal("the failed blob was not reported")
	}
	if got, want := serverNames(servers, "featured"), []string{"Arena", "Builder", "Cave"}; !slices.Equal(got, want) {
		t.Fatalf("featured = %v, want %v", got, want)
	}
	if got, want := serverNames(servers, "creator"), []string{"Desert"}; !slices.Equal(got, want) {
		t.Fatalf("creators = %v, want %v", got, want)
	}
	arena := serverNamed(t, servers, "Arena")
	if arena.Logo.URL != "https://cdn.example.test/arena-logo.png" || arena.Background.URL != "https://cdn.example.test/arena-wide.png" {
		t.Fatalf("layout art = %+v", arena)
	}
	if builder := serverNamed(t, servers, "Builder"); builder.Logo.URL != "https://cdn.example.test/builder.png" {
		t.Fatalf("listing art = %+v", builder)
	}
}

// An experience named by a list before its own fab keeps the list's place and gains the fab's details.
func TestServersTabMergesRepeatedExperiences(t *testing.T) {
	services := &fakeServices{responses: map[string]func(*http.Request) (int, string){
		tabPath: answer(http.StatusOK, `{"result":{"layoutStructure":{"body":{"fabs":[
{"$type":"ExperienceListFab","variant":"hero","pagedExperiences":{"experiences":[{"experienceId":"`+arenaID+`","mode":"Public","title":{"value":"Arena"}},{"experienceId":"`+caveID+`","mode":"Public","title":{"value":"Cave"}}]}},
{"$type":"ExperienceFab","variant":"feature-play","experience":{"experienceId":"`+caveID+`","mode":"Public","title":{"value":"Cave"},"description":{"value":"Dig."},
 "backgroundImage":{"full":{"url":"https://cdn.example.test/cave-wide.png"}},"listing":{"motd":{"value":"DEEP"}}}}]}}}}`),
		blobPath: answer(http.StatusOK, discoveryBlob()),
	}}
	servers, err := services.load(t, fixedTokens{})
	if err != nil || len(servers) != 2 || servers[0].Name != "Arena" {
		t.Fatalf("servers = %+v, err = %v", servers, err)
	}
	if cave := servers[1]; cave.Description != "Dig." || cave.Caption != "DEEP" || cave.Background.URL != "https://cdn.example.test/cave-wide.png" {
		t.Fatalf("cave = %+v", cave)
	}
}

// A listing without a detail link takes one from its duplicate, whichever section comes first.
func TestServersTabKeepsADuplicatesDetailLink(t *testing.T) {
	fab := func(variant, link string) string {
		return `{"$type":"ExperienceListFab","variant":"` + variant + `","pagedExperiences":{"experiences":[{"experienceId":"` + arenaID + `","mode":"Public","title":{"value":"Arena"}` + link + `}]}}`
	}
	featured, grid := fab("hero", ""), fab("grid", `,"linksTo":{"type":"layout","id":"pdp"}`)
	unusable := fab("hero", `,"linksTo":{"type":"layout","id":"bad%2Fid"}`)
	for name, fabs := range map[string]string{
		"featured first": featured + "," + grid, "grid first": grid + "," + featured, "unusable link first": unusable + "," + grid,
	} {
		t.Run(name, func(t *testing.T) {
			services := &fakeServices{responses: map[string]func(*http.Request) (int, string){
				tabPath:  answer(http.StatusOK, `{"result":{"layoutStructure":{"body":{"fabs":[`+fabs+`]}}}}`),
				blobPath: answer(http.StatusOK, discoveryBlob()),
				"/api/v1.0/layout/pdp": answer(http.StatusOK, `{"result":{"layoutStructure":{"body":{"fabs":[{"$type":"ExperiencePdpFab","experiencePdp":{
"description":{"value":"From the page."},"banner":{"full":{"url":"https://cdn.example.test/page.png"}}}}]}}}}`),
			}}
			servers, err := services.load(t, fixedTokens{})
			if err != nil || len(servers) != 1 || servers[0].Group != "featured" {
				t.Fatalf("servers = %+v, err = %v", servers, err)
			}
			if servers[0].Description != "From the page." || servers[0].Background.URL != "https://cdn.example.test/page.png" {
				t.Fatalf("the duplicate's detail link was lost: %+v", servers[0])
			}
		})
	}
}

// An experience the layout marks non-public stays hidden when the layout has nothing else to list.
func TestServersTabFallbackHidesPrivateExperiences(t *testing.T) {
	services := &fakeServices{responses: map[string]func(*http.Request) (int, string){
		tabPath: answer(http.StatusOK, `{"result":{"layoutStructure":{"body":{"fabs":[{"$type":"ExperienceListFab","variant":"grid","pagedExperiences":{"experiences":[
{"experienceId":"`+hiddenID+`","mode":"Private","title":{"value":"Hidden"}}]}}]}}}}`),
		blobPath: answer(http.StatusOK, discoveryBlob(discoveryItem(hiddenID, "Hidden", "Private."), discoveryItem(desertID, "Desert", "Dry."))),
	}}
	servers, err := services.load(t, fixedTokens{})
	if err == nil {
		t.Fatal("the layout without public experiences was not reported")
	}
	if len(servers) != 1 || servers[0].Name != "Desert" {
		t.Fatalf("servers = %+v, want only Desert", servers)
	}
}

// tabWith answers the Servers tab request with a layout of the given fabs.
func tabWith(fabs string) func(*http.Request) (int, string) {
	return answer(http.StatusOK, `{"result":{"layoutStructure":{"body":{"fabs":[`+fabs+`]}}}}`)
}

// A featured listing without a name takes one from its duplicate and stays featured; one nothing names
// is left out.
func TestServersTabKeepsANamelessListingFeatured(t *testing.T) {
	services := &fakeServices{responses: map[string]func(*http.Request) (int, string){
		tabPath: tabWith(`{"$type":"ExperienceListFab","variant":"hero","pagedExperiences":{"experiences":[{"experienceId":"` + arenaID + `","mode":"Public"},{"experienceId":"` + caveID + `","mode":"Public"}]}},
{"$type":"ExperienceListFab","variant":"grid","pagedExperiences":{"experiences":[{"experienceId":"` + desertID + `","mode":"Public","title":{"value":"Desert"}},{"experienceId":"` + arenaID + `","mode":"Public","title":{"value":"Arena"}}]}}`),
		blobPath: answer(http.StatusOK, discoveryBlob()),
	}}
	servers, err := services.load(t, fixedTokens{})
	if err != nil || !slices.Equal(serverNames(servers, "featured"), []string{"Arena"}) || !slices.Equal(serverNames(servers, "creator"), []string{"Desert"}) {
		t.Fatalf("servers = %+v, err = %v", servers, err)
	}
}

// A listing without a mode is not listed from the layout, but does not hide the blob's entry either.
func TestServersTabMissingModeLeavesTheBlobEntry(t *testing.T) {
	services := &fakeServices{responses: map[string]func(*http.Request) (int, string){
		tabPath:  tabWith(`{"$type":"ExperienceListFab","variant":"hero","pagedExperiences":{"experiences":[{"experienceId":"` + arenaID + `","mode":"Public","title":{"value":"Arena"}},{"experienceId":"` + desertID + `","title":{"value":"Unmoded"}}]}}`),
		blobPath: answer(http.StatusOK, discoveryBlob(discoveryItem(desertID, "Desert", "Dry."))),
	}}
	servers, err := services.load(t, fixedTokens{})
	if err != nil || !slices.Equal(serverNames(servers, "featured"), []string{"Arena"}) || !slices.Equal(serverNames(servers, "creator"), []string{"Desert"}) {
		t.Fatalf("servers = %+v, err = %v", servers, err)
	}
}

// An insecure size does not hide a usable smaller one.
func TestLayoutImageTriesEverySize(t *testing.T) {
	insecure, secure := &layout.ImageURL{URL: "http://insecure.test/full.png"}, &layout.ImageURL{URL: "https://cdn.example.test/half.png"}
	if got := layoutImage(layout.Image{Full: insecure, Half: secure}); got.URL != secure.URL {
		t.Fatalf("image = %+v", got)
	}
}

// The service token is never sent to a layout endpoint that is not https; the blob is used instead.
func TestServersTabRefusesAnInsecureLayoutEndpoint(t *testing.T) {
	services := &fakeServices{responses: map[string]func(*http.Request) (int, string){
		tabPath: answer(http.StatusOK, serversTabFixture), blobPath: answer(http.StatusOK, discoveryBlob(discoveryItem(desertID, "Desert", "Dry."))),
	}}
	servers, err := serversTab(context.Background(), tabDiscovery("http://layout.example.test"), fixedTokens{}, &http.Client{Transport: services})
	if err == nil || len(servers) != 1 || servers[0].Name != "Desert" || slices.Contains(services.requests, "POST "+tabPath) {
		t.Fatalf("servers = %+v, requests = %v, err = %v", servers, services.requests, err)
	}
}

// A failed, malformed or empty layout falls back to the blob's ranks without its development entries.
func TestServersTabFallsBackToTheBlob(t *testing.T) {
	ranked := strings.Replace(discoveryItem(arenaID, "Arena", "Fight."), `"newsTitle"`, `"rank":3,"newsTitle"`, 1)
	blob := discoveryBlob(discoveryItem(desertID, "Desert", "Dry."), discoveryItem(caveID, "Cave Dev", "Dig."), ranked)
	for name, tab := range map[string]func(*http.Request) (int, string){
		"unavailable":  answer(http.StatusForbidden, `{}`),
		"malformed id": answer(http.StatusOK, strings.Replace(serversTabFixture, desertID, "not-a-uuid", 1)),
		"no listings":  answer(http.StatusOK, `{"result":{"layoutStructure":{"body":{"fabs":[]}}}}`),
	} {
		t.Run(name, func(t *testing.T) {
			services := &fakeServices{responses: map[string]func(*http.Request) (int, string){tabPath: tab, blobPath: answer(http.StatusOK, blob)}}
			servers, err := services.load(t, fixedTokens{})
			if err == nil {
				t.Fatal("the failed layout was not reported")
			}
			if len(servers) != 2 || servers[0].Name != "Arena" || servers[0].Group != "featured" || servers[1].Name != "Desert" || servers[1].Group != "creator" {
				t.Fatalf("servers = %+v", servers)
			}
		})
	}
}

// A layout that lists only non-public experiences is an answer: the empty list replaces a cached one
// that still names them, whether or not the blob loads.
func TestServersTabOnlyPrivateIsAnEmptyResult(t *testing.T) {
	private := tabWith(`{"$type":"ExperienceListFab","variant":"grid","pagedExperiences":{"experiences":[{"experienceId":"` + hiddenID + `","mode":"Private","title":{"value":"Hidden"}}]}}`)
	for name, blob := range map[string]func(*http.Request) (int, string){
		"blob lists only it": answer(http.StatusOK, discoveryBlob(discoveryItem(hiddenID, "Hidden", "Private."))),
		"blob unavailable":   answer(http.StatusForbidden, `{}`),
	} {
		t.Run(name, func(t *testing.T) {
			services := &fakeServices{responses: map[string]func(*http.Request) (int, string){tabPath: private, blobPath: blob}}
			servers, err := services.load(t, fixedTokens{})
			if servers == nil || len(servers) != 0 || !errors.Is(err, ErrServersPartial) {
				t.Fatalf("servers = %#v, err = %v; want an empty partial result", servers, err)
			}
		})
	}
}

// An empty layout excludes nothing, so without blob rows it is a failure that keeps the cached list.
func TestServersTabEmptyLayoutIsNotAResult(t *testing.T) {
	services := &fakeServices{responses: map[string]func(*http.Request) (int, string){tabPath: tabWith(""), blobPath: answer(http.StatusOK, discoveryBlob())}}
	if servers, err := services.load(t, fixedTokens{}); err == nil || errors.Is(err, ErrServersPartial) || len(servers) != 0 {
		t.Fatalf("servers = %+v, err = %v; want a failure", servers, err)
	}
}

// A redirect off https would carry the service token in cleartext, so none is followed; one that stays
// on https is.
func TestServersTabFollowsOnlyHTTPSRedirects(t *testing.T) {
	const pagePath = "/api/v1.0/layout/pdp"
	responses := map[string]func(*http.Request) (int, string){
		tabPath:  tabWith(`{"$type":"ExperienceListFab","variant":"hero","pagedExperiences":{"experiences":[{"experienceId":"` + arenaID + `","mode":"Public","title":{"value":"Arena"},"linksTo":{"type":"layout","id":"pdp"}}]}}`),
		pagePath: tabWith(`{"$type":"ExperiencePdpFab","experiencePdp":{"description":{"value":"From the page."},"banner":{"full":{"url":"https://cdn.example.test/page.png"}}}}`),
		blobPath: answer(http.StatusOK, discoveryBlob(discoveryItem(desertID, "Desert", "Dry."))),
	}
	for name, redirected := range map[string]string{"tab": tabPath, "detail": pagePath, "blob": blobPath} {
		for _, scheme := range []string{"http", "https"} {
			t.Run(name+" to "+scheme, func(t *testing.T) {
				services := &fakeServices{responses: responses}
				var followed []string
				client := &http.Client{Transport: roundTripFunc(func(request *http.Request) (*http.Response, error) {
					if request.URL.Path == redirected {
						target := scheme + "://" + request.URL.Host + "/moved" + request.URL.Path
						return &http.Response{StatusCode: http.StatusTemporaryRedirect, Header: http.Header{"Location": {target}}, Body: http.NoBody, Request: request}, nil
					}
					if path, moved := strings.CutPrefix(request.URL.Path, "/moved"); moved {
						followed = append(followed, request.URL.Scheme+" "+request.Header.Get("Authorization"))
						request = request.Clone(request.Context())
						request.URL.Path = path
					}
					return services.RoundTrip(request)
				})}
				servers, err := serversTab(context.Background(), tabDiscovery("https://layout.example.test"), fixedTokens{}, client)
				if scheme == "https" {
					if err != nil || !slices.Equal(followed, []string{"https MCToken synthetic"}) || len(servers) != 2 || servers[0].Description != "From the page." {
						t.Fatalf("servers = %+v, followed = %v, err = %v", servers, followed, err)
					}
					return
				}
				if len(followed) != 0 {
					t.Fatalf("the token left https: %v", followed)
				}
				if !errors.Is(err, ErrServersPartial) || len(servers) == 0 {
					t.Fatalf("servers = %+v, err = %v; want the other source's rows", servers, err)
				}
			})
		}
	}
}

// With neither source there is no list to show, so callers keep their last good one.
func TestServersTabFailsOnlyWithoutBothSources(t *testing.T) {
	servers, err := new(fakeServices).load(t, fixedTokens{})
	if err == nil || errors.Is(err, ErrServersPartial) || len(servers) != 0 {
		t.Fatalf("servers = %+v, err = %v", servers, err)
	}
	var response *service.ResponseError
	if !errors.As(err, &response) || response.StatusCode != http.StatusNotFound {
		t.Fatalf("err = %v", err)
	}
}

// Once either source finishes, with rows or an error, a stalled one cannot hold the list for its whole
// call timeout.
func TestServersTabBoundsAStalledSource(t *testing.T) {
	stall := func(request *http.Request) (int, string) {
		<-request.Context().Done()
		return 0, ""
	}
	blob := discoveryBlob(discoveryItem(desertID, "Desert", "Dry."))
	for name, tc := range map[string]struct {
		tab, blob func(*http.Request) (int, string)
		listed    bool
	}{
		"layout after the blob":         {stall, answer(http.StatusOK, blob), true},
		"blob after the layout":         {answer(http.StatusOK, serversTabFixture), stall, true},
		"layout after a refused blob":   {stall, answer(http.StatusForbidden, `{}`), false},
		"blob after a refused layout":   {answer(http.StatusForbidden, `{}`), stall, false},
		"blob after a malformed layout": {answer(http.StatusOK, `{"result":`), stall, false},
		"layout after a malformed blob": {stall, answer(http.StatusOK, `{"data":`), false},
	} {
		t.Run(name, func(t *testing.T) {
			synctest.Test(t, func(t *testing.T) {
				services := &fakeServices{responses: map[string]func(*http.Request) (int, string){tabPath: tc.tab, blobPath: tc.blob}}
				started := time.Now()
				servers, err := services.load(t, fixedTokens{})
				if err == nil || (len(servers) > 0) != tc.listed {
					t.Fatalf("servers = %+v, err = %v", servers, err)
				}
				if elapsed := time.Since(started); elapsed != companionGrace {
					t.Fatalf("waited %v, want %v", elapsed, companionGrace)
				}
			})
		})
	}
}

// slowSignIn issues tokens only once a sign-in longer than companionGrace has finished.
type slowSignIn struct{ ready time.Time }

func (s slowSignIn) ServiceToken(ctx context.Context) (*service.Token, error) {
	select {
	case <-time.After(time.Until(s.ready)):
		return fixedTokens{}.ServiceToken(ctx)
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

// A slow sign-in, which both sources wait for, is not charged against the grace an early failure starts.
func TestServersTabGraceExcludesSignIn(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		services := &fakeServices{responses: map[string]func(*http.Request) (int, string){
			blobPath: answer(http.StatusOK, discoveryBlob(discoveryItem(desertID, "Desert", "Dry."))),
		}}
		tokens := slowSignIn{ready: time.Now().Add(companionGrace + time.Second)}
		discovery := &service.Discovery{ServiceEnvironments: map[string]map[string]json.RawMessage{
			"gatherings": {"prod": json.RawMessage(`{"serviceUri":"https://gatherings.example.test"}`)},
		}}
		servers, err := serversTab(context.Background(), discovery, tokens, &http.Client{Transport: services})
		if err == nil || len(servers) != 1 || servers[0].Name != "Desert" {
			t.Fatalf("servers = %+v, err = %v", servers, err)
		}
	})
}

// configuredTokens serves a token whose service configuration names another Servers tab layout.
type configuredTokens struct{ fixedTokens }

func (c configuredTokens) ServiceToken(ctx context.Context) (*service.Token, error) {
	token, err := c.fixedTokens.ServiceToken(ctx)
	token.Configuration = map[string]service.Configuration{"minecraft": {ID: "Minecraft", Parameters: map[string]string{serversTabParameter: " ServerTabB "}}}
	return token, err
}

func TestServersTabLoadsTheConfiguredLayout(t *testing.T) {
	services := &fakeServices{responses: map[string]func(*http.Request) (int, string){
		"/api/v1.0/layout/ServerTabB": answer(http.StatusOK, serversTabFixture),
		blobPath:                      answer(http.StatusOK, discoveryBlob()),
	}}
	servers, err := services.load(t, configuredTokens{})
	if len(serverNames(servers, "featured")) != 3 {
		t.Fatalf("servers = %+v, err = %v", servers, err)
	}
	if slices.Contains(services.requests, "POST "+tabPath) {
		t.Fatalf("requests = %v", services.requests)
	}
}

// Whole marker words hide an unlisted entry; public names that merely contain one stay.
func TestNonPublicListing(t *testing.T) {
	for _, tc := range []struct {
		name, description string
		want              bool
	}{
		{"Snowball Showdown Dev", "", true},
		{"[Staging] Arena", "", true},
		{"Colosseum", "A Studio Test Experience where you can help us.", true},
		{"Arena", "Dev entry point", true},
		{"FarmIt! Beta", "Plant, raise and trade.", false},
		{"Devil's Island", "Put your skills to the test in this experience.", false},
		{"The Hive", "Developed by players.", false},
	} {
		if got := nonPublicListing(tc.name, tc.description); got != tc.want {
			t.Errorf("nonPublicListing(%q, %q) = %v, want %v", tc.name, tc.description, got, tc.want)
		}
	}
}
