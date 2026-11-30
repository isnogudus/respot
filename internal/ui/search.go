package ui

import (
	"context"
	"errors"
	"fmt"
	"strings"

	tea "github.com/charmbracelet/bubbletea"

	"github.com/isnogudus/respot/internal/api"
)

// searchKind is what a search page lists.
type searchKind int

const (
	searchTop searchKind = iota // the best results of every kind
	searchTracks
	searchArtists
	searchAlbums
	searchPlaylists
)

// searchKinds is the order the kinds show in on the overview.
var searchKinds = []searchKind{searchTracks, searchArtists, searchAlbums, searchPlaylists}

func (k searchKind) noun() string {
	switch k {
	case searchTracks:
		return "tracks"
	case searchArtists:
		return "artists"
	case searchAlbums:
		return "albums"
	case searchPlaylists:
		return "playlists"
	}
	return "results"
}

const (
	// searchFirst is how many results of each kind a search loads first.
	searchFirst = 20
	// searchMoreAhead loads the next results once the cursor is this close
	// to the end of what is loaded.
	searchMoreAhead = 10
	// searchMaxResults is as far as Spotify pages through results.
	searchMaxResults = 1000
)

// searchTopN is how many results of a kind the overview shows.
func searchTopN(k searchKind) int {
	if k == searchTracks {
		return 5
	}
	return 3
}

// searchList is what a search found of one kind so far.
type searchList struct {
	rows    []row
	seen    map[string]bool
	next    int // offset of the next page
	total   int
	loading bool
	done    bool
	err     error
}

// searchState holds the results of one query.
type searchState struct {
	query string
	lists map[searchKind]*searchList
}

type searchMsg struct {
	query  string
	kind   searchKind
	offset int
	rows   []row
	n      int // results on the page, duplicates included
	total  int
	err    error
}

// startSearch searches Spotify for q and opens its overview.
func (m Model) startSearch(q string) (tea.Model, tea.Cmd) {
	q = strings.Join(strings.Fields(q), " ")
	if q == "" {
		return m, nil
	}
	st := &searchState{query: q, lists: map[searchKind]*searchList{}}
	if m.searches == nil {
		m.searches = map[string]*searchState{}
	}
	m.searches[q] = st
	var cmds []tea.Cmd
	for _, k := range searchKinds {
		st.lists[k] = &searchList{seen: map[string]bool{}, loading: true}
		cmds = append(cmds, m.fetchSearch(q, k, 0, searchFirst))
	}
	nm, cmd := m.push(page{kind: pageSearch, title: "Search “" + q + "”", query: q, search: searchTop})
	return nm, tea.Batch(append(cmds, cmd)...)
}

func (m Model) fetchSearch(q string, kind searchKind, offset, limit int) tea.Cmd {
	c := m.client
	return func() tea.Msg {
		ctx, cancel := context.WithTimeout(context.Background(), requestTimeout)
		defer cancel()
		msg := searchMsg{query: q, kind: kind, offset: offset}
		switch kind {
		case searchTracks:
			p, err := c.SearchTracks(ctx, q, offset, limit)
			if msg.err = err; err == nil {
				msg.n, msg.total = len(p.Items), p.Total
				for i := range p.Items {
					t := &p.Items[i]
					it := &api.ContextTrackItem{URI: t.URI, Track: t}
					msg.rows = append(msg.rows, row{kind: rowTrack, label: trackTitle(*it), uri: t.URI, track: it})
				}
			}
		case searchArtists:
			p, err := c.SearchArtists(ctx, q, offset, limit)
			if msg.err = err; err == nil {
				msg.n, msg.total = len(p.Items), p.Total
				for _, a := range p.Items {
					msg.rows = append(msg.rows, artistRow(a))
				}
			}
		case searchAlbums:
			p, err := c.SearchAlbums(ctx, q, offset, limit)
			if msg.err = err; err == nil {
				msg.n, msg.total = len(p.Items), p.Total
				for _, a := range p.Items {
					msg.rows = append(msg.rows, albumRow(a))
				}
			}
		case searchPlaylists:
			p, err := c.SearchPlaylists(ctx, q, offset, limit)
			if msg.err = err; err == nil {
				msg.n, msg.total = len(p.Items), p.Total
				for _, pl := range p.Items {
					msg.rows = append(msg.rows, searchPlaylistRow(pl))
				}
			}
		}
		return msg
	}
}

func searchPlaylistRow(p api.SearchPlaylist) row {
	info := ""
	switch p.OwnerUsername {
	case "":
	case "spotify":
		info = "by Spotify"
	default:
		info = "by " + p.OwnerUsername
	}
	return row{icon: "≡", label: orURI(p.Name, p.URI), info: info, uri: p.URI,
		open: &page{kind: pageTracks, title: orURI(p.Name, p.URI), uri: p.URI}}
}

func (m Model) applySearch(msg searchMsg) (tea.Model, tea.Cmd) {
	st := m.searches[msg.query]
	if st == nil {
		return m, nil
	}
	l := st.lists[msg.kind]
	l.loading = false
	if msg.err != nil {
		l.err = msg.err
		if len(l.rows) > 0 && m.page().kind == pageSearch && m.page().search == msg.kind {
			m.setErr(errors.New(searchErrText(msg.err))) // more results could not load
		}
		return m, nil
	}
	l.err = nil
	// Pages may repeat a result: each shows once.
	for _, r := range msg.rows {
		if l.seen[r.uri] {
			continue
		}
		l.seen[r.uri] = true
		r.index = len(l.rows)
		l.rows = append(l.rows, r)
	}
	l.next = msg.offset + msg.n
	l.total = msg.total
	l.done = msg.n == 0 || l.next >= msg.total || l.next >= searchMaxResults
	m.clampCursor()
	return m, tea.Batch(m.fetchLiked(), m.searchMore())
}

// searchMore loads the next results of the search page on top once the
// cursor nears the end of what is loaded.
func (m Model) searchMore() tea.Cmd {
	p := m.page()
	if p.kind != pageSearch || p.search == searchTop {
		return nil
	}
	l := m.searchList(p)
	if l == nil || l.loading || l.done || l.err != nil || p.cursor < len(l.rows)-searchMoreAhead {
		return nil
	}
	l.loading = true
	return m.fetchSearch(p.query, p.search, l.next, api.MaxSearchLimit)
}

func (m Model) searchList(p *page) *searchList {
	st := m.searches[p.query]
	if st == nil {
		return nil
	}
	return st.lists[p.search]
}

// searchRows lists a search page: on the overview the best results of each
// kind, each followed by a row opening all of them.
func (m Model) searchRows(p *page) []row {
	st := m.searches[p.query]
	if st == nil {
		return nil
	}
	if p.search != searchTop {
		return st.lists[p.search].rows
	}
	var rows []row
	for _, k := range searchKinds {
		l := st.lists[k]
		n := min(len(l.rows), searchTopN(k))
		rows = append(rows, l.rows[:n]...)
		if len(l.rows) > n {
			rows = append(rows, row{icon: "…", label: "All " + k.noun(), info: searchCount(l),
				open: &page{kind: pageSearch, title: strings.ToUpper(k.noun()[:1]) + k.noun()[1:], query: p.query, search: k}})
		}
	}
	return rows
}

// searchCount is how many results Spotify reckons there are.
func searchCount(l *searchList) string {
	if l.done {
		return fmt.Sprint(len(l.rows))
	}
	return fmt.Sprintf("about %d", l.total)
}

// searchEmptyText explains a search page without rows.
func (m Model) searchEmptyText(p *page) string {
	st := m.searches[p.query]
	if st == nil {
		return "Search with S."
	}
	kinds := searchKinds
	if p.search != searchTop {
		kinds = []searchKind{p.search}
	}
	var err error
	for _, k := range kinds {
		l := st.lists[k]
		if l.loading {
			return "Searching for “" + p.query + "” …"
		}
		if err == nil {
			err = l.err
		}
	}
	if err != nil {
		return searchErrText(err)
	}
	return "Nothing found for “" + p.query + "”."
}

func searchErrText(err error) string {
	var limited *api.SearchRateLimitedError
	switch {
	case errors.Is(err, api.ErrSearchDisabled):
		return "The daemon does not search: set search.enabled: true in its config and restart it."
	case errors.Is(err, api.ErrNoSession):
		return "The daemon has no Spotify session yet."
	case errors.As(err, &limited):
		return limited.Error() + "."
	}
	return "Search failed: " + err.Error()
}
