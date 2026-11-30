package ui

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync"
	"testing"

	tea "github.com/charmbracelet/bubbletea"
	"github.com/charmbracelet/x/ansi"

	"github.com/isnogudus/respot/internal/api"
)

// fakeSearch answers /search/* with numbered results and records the
// requests; status, when set, is the answer instead.
type fakeSearch struct {
	mu       sync.Mutex
	total    int
	status   int
	header   http.Header
	requests []string // "kind offset limit"
	plays    []map[string]any
}

func (f *fakeSearch) client(t *testing.T) *api.Client {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/player/play" {
			var body map[string]any
			_ = json.NewDecoder(r.Body).Decode(&body)
			f.mu.Lock()
			f.plays = append(f.plays, body)
			f.mu.Unlock()
			return
		}
		kind, ok := strings.CutPrefix(r.URL.Path, "/search/")
		if !ok {
			return
		}
		q := r.URL.Query()
		offset, _ := strconv.Atoi(q.Get("offset"))
		limit, _ := strconv.Atoi(q.Get("limit"))
		f.mu.Lock()
		f.requests = append(f.requests, fmt.Sprint(kind, " ", offset, " ", limit))
		f.mu.Unlock()
		if f.status != 0 {
			for k, v := range f.header {
				w.Header()[k] = v
			}
			w.WriteHeader(f.status)
			return
		}
		var items []map[string]any
		for i := offset; i < min(offset+limit, f.total); i++ {
			uri := fmt.Sprintf("spotify:%s:%d", strings.TrimSuffix(kind, "s"), i)
			items = append(items, map[string]any{"uri": uri, "name": fmt.Sprint(q.Get("q"), " ", kind, " ", i),
				"artist_names": []string{"Adele"}, "duration": 1000, "owner_username": "spotify"})
		}
		_ = json.NewEncoder(w).Encode(map[string]any{"total": f.total, "offset": offset, "limit": limit, "items": items})
	}))
	t.Cleanup(srv.Close)
	return api.New(srv.URL)
}

func (f *fakeSearch) asked(req string) bool {
	f.mu.Lock()
	defer f.mu.Unlock()
	for _, r := range f.requests {
		if r == req {
			return true
		}
	}
	return false
}

// runAll executes cmd and what it batches, feeding each message back.
func runAll(m Model, cmd tea.Cmd) Model {
	if cmd == nil {
		return m
	}
	msg := cmd()
	if batch, ok := msg.(tea.BatchMsg); ok {
		for _, c := range batch {
			m = runAll(m, c)
		}
		return m
	}
	nm, next := m.Update(msg)
	return runAll(nm.(Model), next)
}

func searchFor(t *testing.T, m Model, q string) Model {
	t.Helper()
	m = update(m, key("S"))
	if m.mode != inputSearch {
		t.Fatalf("S must ask what to search for")
	}
	m = typeText(m, q)
	nm, cmd := m.Update(key("enter"))
	return runAll(nm.(Model), cmd)
}

func TestSearchShowsTheBestOfEachKind(t *testing.T) {
	f := &fakeSearch{total: 100}
	m := searchFor(t, newTestModelWith(t, f.client(t)), "  adele  ")

	for _, kind := range []string{"tracks", "artists", "albums", "playlists"} {
		if !f.asked(kind + " 0 20") {
			t.Fatalf("a search must ask for %s, asked %q", kind, f.requests)
		}
	}
	if crumbs := ansi.Strip(m.renderBreadcrumb(100)); !strings.Contains(crumbs, "Search “adele”") {
		t.Fatalf("breadcrumb = %q", crumbs)
	}
	got := strings.Join(labels(m.rows()), "|")
	want := strings.Join([]string{
		"adele tracks 0 — Adele", "adele tracks 1 — Adele", "adele tracks 2 — Adele", "adele tracks 3 — Adele", "adele tracks 4 — Adele", "All tracks",
		"adele artists 0", "adele artists 1", "adele artists 2", "All artists",
		"adele albums 0 — Adele", "adele albums 1 — Adele", "adele albums 2 — Adele", "All albums",
		"adele playlists 0", "adele playlists 1", "adele playlists 2", "All playlists",
	}, "|")
	if got != want {
		t.Fatalf("rows\n got %s\nwant %s", got, want)
	}
	if r := m.rows()[6]; r.open == nil || r.open.kind != pageTracks || r.open.uri != "spotify:artist:0" {
		t.Fatalf("an artist opens its page, row = %+v", r)
	}
}

func TestEnterOnAFoundTrackPlaysIt(t *testing.T) {
	f := &fakeSearch{total: 10}
	m := searchFor(t, newTestModelWith(t, f.client(t)), "adele")
	m = press(m, "down") // tracks 1

	nm, cmd := m.Update(key("enter"))
	_ = runAll(nm.(Model), cmd)
	if len(f.plays) != 1 || f.plays[0]["uri"] != "spotify:track:1" || f.plays[0]["skip_to_uri"] != nil {
		t.Fatalf("plays = %v", f.plays)
	}
}

func TestAllTracksLoadsMoreWhileScrolling(t *testing.T) {
	f := &fakeSearch{total: 60}
	m := searchFor(t, newTestModelWith(t, f.client(t)), "adele")
	m.page().cursor = 5 // All tracks
	nm, cmd := m.Update(key("enter"))
	m = runAll(nm.(Model), cmd)
	if m.page().kind != pageSearch || len(m.rows()) != 20 {
		t.Fatalf("All tracks lists the 20 loaded, got %d on %+v", len(m.rows()), *m.page())
	}
	if info := ansi.Strip(m.renderBreadcrumb(100)); !strings.Contains(info, "20 of about 60") {
		t.Fatalf("breadcrumb = %q", info)
	}

	for range 9 {
		m = update(m, key("down"))
	}
	if f.asked("tracks 20 50") {
		t.Fatalf("more must not load before the cursor nears the end")
	}
	nm, cmd = m.Update(key("down")) // 10 from the end
	m = runAll(nm.(Model), cmd)
	if !f.asked("tracks 20 50") || len(m.rows()) != 60 {
		t.Fatalf("nearing the end loads the next results, rows %d, asked %q", len(m.rows()), f.requests)
	}
	if r := m.rows()[59]; r.index != 59 || r.label != "adele tracks 59 — Adele" {
		t.Fatalf("last row = %+v", r)
	}

	m.page().cursor = 59
	nm, cmd = m.Update(key("up"))
	_ = runAll(nm.(Model), cmd)
	if n := len(f.requests); f.requests[n-1] != "tracks 20 50" {
		t.Fatalf("all results are loaded: nothing more is asked, asked %q", f.requests)
	}
}

func TestSearchExplainsWhyItFound(t *testing.T) {
	for name, tc := range map[string]struct {
		f    *fakeSearch
		want string
	}{
		"nothing":      {&fakeSearch{}, "Nothing found for “zzz”."},
		"disabled":     {&fakeSearch{status: http.StatusNotFound}, "The daemon does not search: set search.enabled: true in its config and restart it."},
		"rate limited": {&fakeSearch{status: http.StatusTooManyRequests, header: http.Header{"Retry-After": {"30"}}}, "Spotify rate limited the search; try again in 30s."},
		"failing":      {&fakeSearch{status: http.StatusBadGateway}, "Search failed: search tracks: 502 Bad Gateway"},
	} {
		t.Run(name, func(t *testing.T) {
			m := searchFor(t, newTestModelWith(t, tc.f.client(t)), "zzz")
			if got := m.emptyText(); got != tc.want {
				t.Fatalf("empty text = %q, want %q", got, tc.want)
			}
		})
	}
}

func TestEmptySearchDoesNothing(t *testing.T) {
	f := &fakeSearch{}
	m := searchFor(t, newTestModelWith(t, f.client(t)), "   ")
	if m.page().kind == pageSearch || len(f.requests) > 0 {
		t.Fatalf("a blank query must not search")
	}
}
