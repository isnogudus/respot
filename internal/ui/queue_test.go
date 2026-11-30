package ui

import (
	"testing"

	"github.com/isnogudus/respot/internal/api"
)

// playingQueued has the daemon play T<track> from the user's queue within
// testCtx (Cool).
func playingQueued(t *testing.T, f *fakeDaemon, m Model, track int) Model {
	t.Helper()
	f.queue = map[string]any{
		"prev_tracks": []any{},
		"track":       map[string]any{"uri": trackURI(track), "provider": "queue"},
		"next_tracks": []any{map[string]any{"uri": trackURI(1), "provider": "context"}},
	}
	m = update(m, status(testCtx, track))
	nm, cmd := m.Update(EventMsg{Type: "queue"})
	return runAll(nm.(Model), cmd)
}

func TestAQueuedTrackSaysSo(t *testing.T) {
	f := &fakeDaemon{}
	m := playingQueued(t, f, newTestModelWith(t, f.client(t)), 9)

	if got := m.playingFrom(); got != "from the queue, then Cool" {
		t.Fatalf("playing from = %q", got)
	}
	if got := m.nowPlayingLabel(); got != "Now playing · queue, then Cool" {
		t.Fatalf("now playing = %q", got)
	}
	if got := m.homeRows()[0].label; got != "Now playing · queue, then Cool" {
		t.Fatalf("home row = %q", got)
	}
}

func TestAQueuedTrackNamesWhereItWasQueuedFrom(t *testing.T) {
	f := &fakeDaemon{}
	m := onLikedSongs(t, newTestModelWith(t, f.client(t)))
	m = press(m, "down", "down") // T2
	nm, cmd := m.Update(key("e"))
	m = runAll(nm.(Model), cmd)

	m = playingQueued(t, f, m, 2)
	if got := m.playingFrom(); got != "from the queue (Liked Songs), then Cool" {
		t.Fatalf("playing from = %q", got)
	}
}

func TestAContextTrackIsFromItsContext(t *testing.T) {
	f := &fakeDaemon{}
	m := newTestModelWith(t, f.client(t))
	f.queue = map[string]any{"prev_tracks": []any{}, "next_tracks": []any{},
		"track": map[string]any{"uri": trackURI(1), "provider": "context"}}
	nm, cmd := m.Update(EventMsg{Type: "queue"})
	m = runAll(nm.(Model), cmd)

	if got := m.playingFrom(); got != "from Cool" {
		t.Fatalf("playing from = %q", got)
	}
	if got := m.nowPlayingLabel(); got != "Now playing · Cool" {
		t.Fatalf("now playing = %q", got)
	}
}

// The queue entry must be the playing track: a stale listing of the play
// order says nothing about a track that started since.
func TestAnOldQueueListingIsIgnored(t *testing.T) {
	m := newTestModel(t)
	m.queue = &api.Queue{Current: &api.QueueEntry{URI: trackURI(7), Provider: "queue"}}
	if m.fromQueue() {
		t.Fatalf("T1 plays, not the queued T7")
	}
	if m.syncQueue() == nil {
		t.Fatalf("the play order must be asked for again")
	}
}
