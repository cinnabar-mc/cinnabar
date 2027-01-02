package control

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"reflect"
	"strings"
	"testing"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

type stubPeople struct {
	stubServices
	people []Person
}

func TestFriendsPeopleSerializedBoundaries(t *testing.T) {
	const id = ^uint64(0)
	first := Person{XUID: "1", Gamertag: "first", Online: true}
	boundary := []Person{first, {XUID: "2", Gamertag: "last", Gamerpic: Image{URL: "x"}}}
	encoded, err := json.Marshal(peopleResultV1{SchemaVersion: 1, Friends: boundary})
	if err != nil {
		t.Fatal(err)
	}
	// Fill the result budget using actual JSON sizes, including the optional URL field.
	boundary[1].Gamerpic.URL = strings.Repeat("x", frameBudget-len(encoded)+1)
	overBoundary := append([]Person{}, boundary...)
	overBoundary[1].Gamerpic.URL += "x"
	oversized := Person{XUID: "3", Gamertag: strings.Repeat("<\"\\", MaxFrameLen)}
	for _, tc := range []struct {
		name   string
		people []Person
		want   []Person
	}{
		{name: "nil", want: []Person{}},
		{name: "empty", people: []Person{}, want: []Person{}},
		{name: "at result budget", people: boundary, want: boundary},
		{name: "one byte over result budget", people: overBoundary, want: []Person{first}},
		{name: "oversized only friend", people: []Person{oversized}, want: []Person{}},
		{name: "escaped oversized trailing friend", people: []Person{first, oversized}, want: []Person{first}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			dir := startServices(t, NewStore(), &stubPeople{people: tc.people})
			raw := exchange(t, dir, []byte(fmt.Sprintf(
				`{"jsonrpc":"2.0","id":%d,"method":%q}`, id, methodFriendsPeople)))
			if len(raw) > MaxFrameLen {
				t.Fatalf("reply with envelope = %d bytes", len(raw))
			}
			var reply struct {
				JSONRPC string         `json:"jsonrpc"`
				ID      uint64         `json:"id"`
				Result  peopleResultV1 `json:"result"`
				Error   *responseError `json:"error"`
			}
			if err := json.Unmarshal(raw, &reply); err != nil {
				t.Fatal(err)
			}
			if reply.JSONRPC != "2.0" || reply.ID != id || reply.Error != nil || reply.Result.SchemaVersion != 1 {
				t.Fatalf("invalid reply envelope: version %q, id %d, error %+v, schema %d",
					reply.JSONRPC, reply.ID, reply.Error, reply.Result.SchemaVersion)
			}
			if !reflect.DeepEqual(reply.Result.Friends, tc.want) {
				t.Fatalf("kept %d friends, want %d with their original values", len(reply.Result.Friends), len(tc.want))
			}
		})
	}
}

func (s *stubPeople) People(context.Context) ([]Person, error) { return s.people, s.err }

func TestFriendsPeopleListsTheAccountsFriends(t *testing.T) {
	stub := &stubPeople{people: []Person{
		{XUID: "2535400000000001", Gamertag: "Alex", Online: true, Gamerpic: Image{URL: "https://a.test/p", Path: "/art/people/p.img"}},
	}}
	dir := startServices(t, NewStore(), stub)
	var result peopleResultV1
	if reply := rpc(t, dir, methodFriendsPeople, ""); reply.Error != nil || json.Unmarshal(reply.Result, &result) != nil ||
		result.SchemaVersion != 1 || len(result.Friends) != 1 || result.Friends[0] != stub.people[0] {
		t.Fatalf("people = %+v / %+v", result, reply.Error)
	}
	if reply := rpc(t, dir, methodFriendsPeople, `{"xuid":"1"}`); reply.Error == nil || reply.Error.Code != -32602 {
		t.Fatalf("params must be rejected: %+v", reply.Error)
	}
	stub.people = nil
	if raw := string(call(t, dir, methodFriendsPeople, "")); !strings.Contains(raw, `"friends":[]`) {
		t.Fatalf("empty people response = %s", raw)
	}
	stub.err = ErrSignedOut
	if reply := rpc(t, dir, methodFriendsPeople, ""); reply.Error == nil || reply.Error.Code != codeSignedOut {
		t.Fatalf("signed out = %+v", reply.Error)
	}
}

func TestFriendsPeopleNeedsAPeopleBackend(t *testing.T) {
	dir := startServices(t, NewStore(), &stubServices{})
	if reply := rpc(t, dir, methodFriendsPeople, ""); reply.Error == nil || reply.Error.Code != codeServicesDisabled {
		t.Fatalf("reply = %+v", reply.Error)
	}
}

// A list too large for one frame loses its trailing (offline) friends rather than failing.
func TestFriendsPeopleFitsOneFrame(t *testing.T) {
	people := make([]Person, 110)
	for index := range people {
		people[index] = Person{
			XUID: fmt.Sprint(2535400000000000 + index), Gamertag: fmt.Sprintf("friend%03d", index), Online: index < 3,
			Gamerpic: Image{URL: "https://images.example.test/image?url=" + strings.Repeat("u", 400), Path: "/art/people/" + strings.Repeat("p", 200)},
		}
	}
	dir := startServices(t, NewStore(), &stubPeople{people: people})
	raw := call(t, dir, methodFriendsPeople, "")
	var reply struct {
		Result peopleResultV1 `json:"result"`
	}
	if err := json.Unmarshal(raw, &reply); err != nil || len(raw) > MaxFrameLen {
		t.Fatalf("reply of %d bytes: %v", len(raw), err)
	}
	friends := reply.Result.Friends
	if len(friends) == 0 || len(friends) >= len(people) || friends[0] != people[0] || friends[len(friends)-1] != people[len(friends)-1] {
		t.Fatalf("kept %d friends", len(friends))
	}
}

func TestPeopleResultLongestPrefix(t *testing.T) {
	people := []Person{
		{XUID: "1", Online: true, Gamertag: "a\x00\xff\u2028", Gamerpic: Image{Path: "a\\b"}},
		{XUID: "2", Gamertag: "雪", Gamerpic: Image{URL: "https://example.test/?a=1&b=<b>"}},
		{XUID: "3", Gamertag: "last"},
	}
	// Leave one byte on either side of an exact fit, with another small friend after it.
	for _, count := range []int{1, 2} {
		for _, delta := range []int{-1, 0, 1} {
			input := append([]Person(nil), people...)
			result := peopleResultV1{SchemaVersion: bridgecontract.ControlSchemaVersion, Friends: input[:count]}
			input[count-1].Gamertag += strings.Repeat("x", frameBudget-encodedLen(result)+delta)
			want := count
			if delta > 0 {
				want--
			}
			result.Friends = input[:want]
			expected, err := json.Marshal(result)
			if err != nil {
				t.Fatal(err)
			}
			got := peopleResult(input)
			actual, err := json.Marshal(got)
			if err != nil || !bytes.Equal(actual, expected) {
				t.Fatalf("prefix %d at budget %+d: kept %d, want %d, error %v", count, delta, len(got.Friends), want, err)
			}
		}
	}
}

func TestPeopleResultDiscardedTailAllocations(t *testing.T) {
	people := make([]Person, 64)
	people[1].Gamertag = strings.Repeat("x", frameBudget)
	allocs := testing.AllocsPerRun(5, func() {
		if got := peopleResult(people); len(got.Friends) != 1 {
			t.Fatalf("kept %d friends, want 1", len(got.Friends))
		}
	})
	if allocs >= float64(len(people)-1) {
		t.Fatalf("%.0f allocations for %d discarded friends", allocs, len(people)-1)
	}
}

func BenchmarkPeopleResult(b *testing.B) {
	for _, tc := range []struct {
		count, urlBytes int
		fill            string
	}{
		{30, 80, "x"}, {100, 80, "x"}, {100, 512, "x"},
		{100, 768, "x"}, {100, 1200, "x"}, {100, 2048, "x"},
		{100, 256, "&"}, {2048, 80, "x"},
	} {
		const prefix = "https://images.example.test/"
		url := prefix + strings.Repeat(tc.fill, tc.urlBytes-len(prefix))
		people := make([]Person, tc.count)
		for i := range people {
			people[i] = Person{
				XUID: fmt.Sprintf("%016d", i+1), Gamertag: fmt.Sprintf("Gamer%07d", i),
				Online: i%3 == 0, Gamerpic: Image{URL: url},
			}
		}
		b.Run(fmt.Sprintf("%d_url%d", tc.count, tc.urlBytes), func(b *testing.B) {
			b.ReportAllocs()
			var result peopleResultV1
			for b.Loop() {
				result = peopleResult(people)
			}
			b.ReportMetric(float64(len(result.Friends)), "friends/op")
		})
	}
}
