package ui

import (
	"encoding/json"
	"strings"
	"testing"
	"time"
)

// loading is the status the daemon reports while it loads the next track:
// still playing, buffering, and no track.
func loading() statusMsg {
	msg := status(testCtx, -1)
	msg.st.Buffering = true
	return msg
}

func refusal(t *testing.T) EventMsg {
	t.Helper()
	data, err := json.Marshal(map[string]any{
		"kind":       "restricted",
		"unplayable": true,
		"message":    "failed creating stream for spotify:track:x: failed retrieving audio key: failed retrieving aes key with code 2",
	})
	if err != nil {
		t.Fatal(err)
	}
	return EventMsg{Type: "playback_error", Data: data}
}

func TestTheLastTrackStaysWhileTheNextOneLoads(t *testing.T) {
	m := newTestModel(t)
	m.statusAt = time.Now().Add(-3 * time.Second)
	m.status.Track.Duration = 10_000

	m = update(m, loading())

	if got := m.currentURI(); got != trackURI(1) {
		t.Fatalf("shown track = %q, want the one still playing", got)
	}
	if !strings.Contains(m.View(), "T1") {
		t.Fatal("the player no longer names the playing track")
	}
	m.statusAt = time.Now().Add(-time.Second)
	if pos := m.position(); pos < 3_900 {
		t.Fatalf("position = %dms, want the held track to keep running", pos)
	}

	m = update(m, status(testCtx, 2))
	if got := m.currentURI(); got != trackURI(2) {
		t.Fatalf("shown track = %q once the next one loaded", got)
	}
}

func TestAStoppedPlayerShowsNoTrack(t *testing.T) {
	m := newTestModel(t)
	msg := status(testCtx, -1)
	msg.st.Stopped = true

	m = update(m, msg)

	if got := m.currentURI(); got != "" {
		t.Fatalf("shown track = %q after the player stopped", got)
	}
}

func TestRefusedKeysInARowSayPlaybackIsThrottled(t *testing.T) {
	m := newTestModel(t)

	for range keyRefusalsBeforeThrottled - 1 {
		m = update(m, refusal(t))
	}
	if m.err != nil {
		t.Fatalf("a gated track or two already reports %v", m.err)
	}

	m = update(m, refusal(t))
	if m.err == nil || !strings.Contains(m.err.Error(), "throttled") {
		t.Fatalf("error = %v, want throttling reported", m.err)
	}

	m.errAt = time.Now().Add(-time.Minute)
	m = update(m, tickMsg{})
	if m.err == nil {
		t.Fatal("the throttling message expired while still throttled")
	}

	m = update(m, EventMsg{Type: "metadata"})
	if m.err != nil || m.keyRefusals != 0 {
		t.Fatalf("error = %v, refusals = %d after a track loaded", m.err, m.keyRefusals)
	}
}

func TestOtherPlaybackErrorsDoNotCountAsRefusals(t *testing.T) {
	m := newTestModel(t)
	data, _ := json.Marshal(map[string]any{"kind": "restricted", "message": "media is restricted"})

	for range keyRefusalsBeforeThrottled + 2 {
		m = update(m, EventMsg{Type: "playback_error", Data: data})
	}

	if m.err != nil {
		t.Fatalf("restricted media reported as %v", m.err)
	}
}

func TestStartingATrackDoesNotPullTheCursorBackWhileItLoads(t *testing.T) {
	m := newTestModel(t)
	m = press(m, "c")
	m = update(m, listMsg{uri: testCtx, ct: testTracks(testCtx, 100)})
	m = press(m, "down", "down", "down") // T4, while T1 plays

	m = update(m, key("enter"))
	m = update(m, loading())
	if c := m.page().cursor; c != 4 {
		t.Fatalf("cursor = %d while T4 loads, want it to stay on T4", c)
	}

	m = update(m, status(testCtx, 4))
	if c := m.page().cursor; c != 4 {
		t.Fatalf("cursor = %d once T4 plays", c)
	}
	m = update(m, status(testCtx, 5))
	if c := m.page().cursor; c != 5 {
		t.Fatalf("cursor = %d, want it to follow playback on to T5", c)
	}
}
