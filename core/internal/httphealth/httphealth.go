// Package httphealth makes http.DefaultTransport ping idle HTTP/2 connections and close dead ones.
package httphealth

import (
	"net/http"
	"time"
)

func init() {
	http.DefaultTransport.(*http.Transport).HTTP2 = &http.HTTP2Config{
		SendPingTimeout: 10 * time.Second,
		PingTimeout:     10 * time.Second,
	}
}
