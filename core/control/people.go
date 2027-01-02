package control

import (
	"context"
	"encoding/json"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

// methodFriendsPeople lists the account's Xbox friends for the invite screen.
const methodFriendsPeople = bridgecontract.MethodFriendsPeople

// PeopleServices lists the account's Xbox friends, already ordered and bounded for the invite
// screen; a Services value may implement it.
type PeopleServices interface {
	People(ctx context.Context) ([]Person, error)
}

// Person is one Xbox friend as the invite screen lists them; the client caches Gamerpic.URL.
type Person struct {
	XUID     string `json:"xuid"`
	Gamertag string `json:"gamertag"`
	Online   bool   `json:"online"`
	Gamerpic Image  `json:"gamerpic"`
}

type peopleResultV1 struct {
	SchemaVersion uint32   `json:"schema_version"`
	Friends       []Person `json:"friends"`
}

// peopleResult keeps the longest ordered prefix that fits one control frame.
func peopleResult(people []Person) peopleResultV1 {
	result := peopleResultV1{SchemaVersion: bridgecontract.ControlSchemaVersion, Friends: people}
	if len(people) == 0 {
		result.Friends = []Person{}
		return result
	}
	var size peopleJSONSize
	enc := json.NewEncoder(&size)
	// Try the full list once when it might fit. Encode appends one newline.
	if peopleMayFit(people) && enc.Encode(result) == nil && size-1 <= frameBudget {
		return result
	}

	result.Friends = people[:0]
	size = 0
	if err := enc.Encode(result); err != nil {
		return result
	}
	// Ignore the newlines after the empty result and first friend. Each later
	// friend's newline accounts for the comma before it in the array.
	size -= 2
	for i := range people {
		if err := enc.Encode(&people[i]); err != nil || size > frameBudget {
			break
		}
		result.Friends = people[:i+1]
	}
	return result
}

// peopleMayFit checks a lower bound of the raw strings and one byte of syntax
// per friend. Only the JSON encoder decides which friends to keep.
func peopleMayFit(people []Person) bool {
	left := frameBudget - len(people)
	for i := range people {
		p := &people[i]
		left -= len(p.XUID) + len(p.Gamertag) + len(p.Gamerpic.URL) + len(p.Gamerpic.Path)
		if left < 0 {
			return false
		}
	}
	return true
}

// peopleJSONSize counts encoded bytes without retaining a copy of the JSON.
type peopleJSONSize int

// Write counts every byte supplied by the JSON encoder.
func (size *peopleJSONSize) Write(p []byte) (int, error) {
	*size += peopleJSONSize(len(p))
	return len(p), nil
}
