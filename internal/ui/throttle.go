package ui

import (
	"encoding/json"
	"fmt"
	"strings"
	"time"

	"github.com/isnogudus/respot/internal/api"
)

// keyRefusalsBeforeThrottled is how many audio keys Spotify may refuse in a
// row before respot says playback is being throttled. A single refusal is an
// ordinary gated track; the daemon starts backing off after the same count.
const keyRefusalsBeforeThrottled = 3

// throttledError is shown while Spotify refuses track after track. It stays
// up until a track loads again, rather than expiring like other errors,
// because the daemon's backoff leaves longer gaps between refusals.
type throttledError struct {
	refusals int
	limited  bool
}

func (e throttledError) Error() string {
	if e.limited {
		return "Spotify is rate limiting playback, the daemon is waiting before the next track"
	}
	return fmt.Sprintf("Spotify refused %d tracks in a row, playback is probably throttled; the daemon is slowing down", e.refusals)
}

// playbackError is the part of the daemon's playback_error event respot uses.
type playbackError struct {
	Kind    string `json:"kind"`
	Message string `json:"message"`
}

// notePlaybackError counts refused audio keys and reports throttling once
// they run on.
func (m *Model) notePlaybackError(data json.RawMessage) {
	var pe playbackError
	if json.Unmarshal(data, &pe) != nil {
		return
	}
	switch {
	case pe.Kind == "rate_limited":
		m.setErr(throttledError{refusals: m.keyRefusals, limited: true})
	case pe.Kind == "restricted" && strings.Contains(pe.Message, "aes key"):
		m.keyRefusals++
		if m.keyRefusals >= keyRefusalsBeforeThrottled {
			m.setErr(throttledError{refusals: m.keyRefusals})
		}
	}
}

// noteTrackLoaded ends a run of refusals, and the message about it.
func (m *Model) noteTrackLoaded() {
	m.keyRefusals = 0
	if _, ok := m.err.(throttledError); ok {
		m.err = nil
	}
}

// holdTrack keeps the last track on display while the daemon is loading the
// next one: the daemon reports no track then, but the old one is still
// playing, and while Spotify refuses keys the gap can last for minutes.
func (m *Model) holdTrack(st *api.Status) (*api.Status, bool) {
	if st == nil || st.Track != nil || st.Stopped || m.status == nil || m.status.Track == nil {
		return st, false
	}
	t := *m.status.Track
	t.Position = m.position()
	held := *st
	held.Track = &t
	return &held, true
}

// errExpired reports whether the shown error has been up long enough to go.
func (m Model) errExpired() bool {
	if _, ok := m.err.(throttledError); ok {
		return false
	}
	return m.err != nil && time.Since(m.errAt) > errorTTL
}
