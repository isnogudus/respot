package ui

import (
	"fmt"
	"net/http"
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/charmbracelet/x/ansi"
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

// order is the daemon's answer listing tracks as its play order, with
// T<playing> the playing one.
func order(playing int, tracks ...int) queueMsg {
	entry := func(i int) api.QueueEntry {
		return api.QueueEntry{URI: trackURI(i), Provider: "context", Track: &api.Track{
			URI: trackURI(i), Name: fmt.Sprint("T", i), ArtistNames: []string{"Band"}, Duration: 1000,
		}}
	}
	at := slices.Index(tracks, playing)
	q := &api.Queue{}
	for _, i := range tracks[:at] {
		q.Prev = append(q.Prev, entry(i))
	}
	cur := entry(playing)
	q.Current = &cur
	for _, i := range tracks[at+1:] {
		q.Next = append(q.Next, entry(i))
	}
	return queueMsg{q: q}
}

func pageText(m Model) string {
	return ansi.Strip(strings.Join(m.renderPage(100), "\n"))
}

// A list of tracks started elsewhere plays without a context: Now playing
// lists the daemon's play order then.
func TestNowPlayingWithoutAContextListsThePlayOrder(t *testing.T) {
	m := newTestModel(t)
	m = update(m, status("", 3))
	m = press(m, "c")
	if n := len(m.rows()); n != 0 {
		t.Fatalf("nothing to list before the daemon gave its play order, got %d rows", n)
	}
	if got := m.emptyText(); got != "Nothing is playing from a playlist, album or Liked Songs." {
		t.Fatalf("empty text = %q", got)
	}

	m = update(m, order(3, 1, 2, 3, 4, 5))
	if got := strings.Join(labels(m.rows()), "|"); got != "T1 — Band|T2 — Band|T3 — Band|T4 — Band|T5 — Band" {
		t.Fatalf("rows = %q", got)
	}
	if m.page().cursor != 2 {
		t.Fatalf("the cursor starts on the playing track, got %d", m.page().cursor)
	}

	page := pageText(m)
	if n := strings.Count(page, "▶"); n != 1 {
		t.Fatalf("only the playing track is marked, got %d marks:\n%s", n, page)
	}
	for _, line := range strings.Split(page, "\n") {
		if strings.Contains(line, "T3 — Band") && !strings.Contains(line, "▶") {
			t.Fatalf("the playing track must be marked: %q", line)
		}
	}
}

func TestTheCursorFollowsThePlayOrder(t *testing.T) {
	m := newTestModel(t)
	m = update(m, status("", 3))
	m = press(m, "c")
	m = update(m, order(3, 1, 2, 3, 4, 5))

	// The next track starts; the daemon lists its order again.
	nm, cmd := m.Update(status("", 4))
	if cmd == nil {
		t.Fatalf("a new track asks for the play order again")
	}
	m = update(nm.(Model), order(4, 1, 2, 3, 4, 5))
	if m.page().cursor != 3 {
		t.Fatalf("the cursor follows playback, got %d", m.page().cursor)
	}

	m = press(m, "up", "up")
	m = update(m, status("", 5))
	m = update(m, order(5, 1, 2, 3, 4, 5))
	if m.page().cursor != 1 {
		t.Fatalf("the cursor stays where the user moved it, got %d", m.page().cursor)
	}
}

// A track the order holds twice is followed where it plays, not where it
// played before.
func TestATrackPlayedTwiceIsFollowedWhereItPlays(t *testing.T) {
	m := newTestModel(t)
	m = update(m, status("", 1))
	m = press(m, "c")
	cur := api.QueueEntry{URI: trackURI(1)}
	m = update(m, queueMsg{q: &api.Queue{
		Prev:    []api.QueueEntry{{URI: trackURI(1)}, {URI: trackURI(2)}},
		Current: &cur,
		Next:    []api.QueueEntry{{URI: trackURI(3)}},
	}})
	if m.page().cursor != 2 {
		t.Fatalf("cursor = %d", m.page().cursor)
	}
	if page := pageText(m); strings.Count(page, "▶") != 1 {
		t.Fatalf("only the entry that plays is marked:\n%s", page)
	}
}

func TestEnterPlaysThePlayOrderFromTheRow(t *testing.T) {
	f := &fakeDaemon{}
	m := newTestModelWith(t, f.client(t))
	m = update(m, status("", 3))
	m = press(m, "c")
	m = update(m, order(3, 1, 2, 3, 4, 5))
	m = press(m, "down", "down") // T5

	nm, cmd := m.Update(key("enter"))
	m = run(nm.(Model), cmd)
	body, ok := f.asked("/player/play")
	if !ok {
		t.Fatalf("the daemon was not asked to play")
	}
	want := map[string]any{
		"uris":        []any{trackURI(1), trackURI(2), trackURI(3), trackURI(4), trackURI(5)},
		"skip_to_uri": trackURI(5),
	}
	if !reflect.DeepEqual(body, want) {
		t.Fatalf("the listed order plays on from the chosen track, asked %v", body)
	}
	if m.err != nil {
		t.Fatalf("err = %v", m.err)
	}
}

func TestEnterOnThePlayOrderWithAnOldDaemon(t *testing.T) {
	f := &fakeDaemon{playErr: http.StatusBadRequest}
	m := newTestModelWith(t, f.client(t))
	m = update(m, status("", 3))
	m = press(m, "c")
	m = update(m, order(3, 1, 2, 3))

	nm, cmd := m.Update(key("enter"))
	m = run(nm.(Model), cmd)
	if m.err == nil || m.err.Error() != "the daemon cannot play from a track of the play order" {
		t.Fatalf("err = %v", m.err)
	}
}

// With a context playing, Now playing lists the context as before.
func TestAContextIsListedRatherThanThePlayOrder(t *testing.T) {
	m := newTestModel(t)
	m = press(m, "c")
	m = update(m, listMsg{uri: testCtx, ct: testTracks(testCtx, 10)})
	m = update(m, order(1, 7, 1, 8))
	if n := len(m.rows()); n != 10 {
		t.Fatalf("the context's tracks are listed, got %d rows", n)
	}
	if m.page().cursor != 1 {
		t.Fatalf("cursor = %d", m.page().cursor)
	}
}

// The playing track is marked in a list it does not play from, too.
func TestThePlayingTrackIsMarkedInAnotherList(t *testing.T) {
	m := newTestModel(t) // T1 of Cool plays
	nm, _ := m.push(page{kind: pageTracks, title: "Theirs", uri: "spotify:playlist:theirs"})
	m = nm.(Model)
	m = update(m, listMsg{uri: "spotify:playlist:theirs", ct: testTracks("spotify:playlist:theirs", 5)})
	page := pageText(m)
	if strings.Count(page, "▶") != 1 {
		t.Fatalf("the playing track must be marked once:\n%s", page)
	}
}

func TestTheRowOfAPausedTrackCarriesThePauseSign(t *testing.T) {
	m := newTestModel(t)
	m = press(m, "c")
	m = update(m, listMsg{uri: testCtx, ct: testTracks(testCtx, 5)})
	st := status(testCtx, 1)
	st.st.Paused = true
	m = update(m, st)
	page := pageText(m)
	if strings.Contains(page, "▶") || strings.Count(page, "⏸") != 1 {
		t.Fatalf("a paused track carries the pause sign:\n%s", page)
	}
}
