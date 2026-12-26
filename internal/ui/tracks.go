package ui

import (
	"context"
	"slices"
	"time"

	tea "github.com/charmbracelet/bubbletea"
)

// listURI is the context the top page lists, or "" when it is no track page.
func (m Model) listURI() string {
	p := m.page()
	switch {
	case p.kind != pageTracks:
		return ""
	case p.nowPlaying():
		return m.contextURI()
	}
	return p.uri
}

func (m Model) fetchList(uri string) tea.Cmd {
	return func() tea.Msg {
		ctx, cancel := context.WithTimeout(context.Background(), requestTimeout)
		defer cancel()
		ct, err := m.client.ContextTracks(ctx, uri)
		return listMsg{uri: uri, ct: ct, err: err}
	}
}

// syncList loads the listings the top page shows or compares with, unless
// they are cached with what the page needs and unchanged.
func (m *Model) syncList() tea.Cmd {
	var cmds []tea.Cmd
	for _, uri := range m.watchedLists() {
		if m.listUsable(uri) {
			continue
		}
		if ls := m.lists[uri]; ls == nil {
			m.lists[uri] = &listState{}
		} else if ls.ct != nil {
			// Shown until the new listing is ready.
			ls.stale, ls.stalls = true, 0
		}
		cmds = append(cmds, m.fetchList(uri))
	}
	return tea.Batch(cmds...)
}

func (m Model) applyList(msg listMsg) (tea.Model, tea.Cmd) {
	ls := m.lists[msg.uri]
	if ls == nil {
		ls = &listState{}
		m.lists[msg.uri] = ls
	}
	if msg.ct != nil && msg.ct.Ready && ls.ct != nil && ls.ct.Ready && msg.ct.Cached <= ls.ct.Cached {
		ls.stalls++
	} else {
		ls.stalls = 0
	}
	switch {
	case ls.stale && msg.err == nil && msg.ct != nil && !msg.ct.Ready && ls.ct != nil:
		// The daemon is enumerating the changed context again: keep showing
		// the old listing rather than an empty page until the new one is ready.
	default:
		ls.ct, ls.err = msg.ct, msg.err
		if msg.ct != nil && msg.ct.Ready {
			ls.stale, ls.at = false, time.Now()
		}
	}
	if !slices.Contains(m.watchedLists(), msg.uri) {
		return m, nil
	}

	m.followCursor(false)
	cmd := tea.Batch(m.fetchLiked(), m.syncPlayingList())
	if msg.ct != nil && !m.listUsable(msg.uri) && ls.stalls < listMaxStalls {
		uri := msg.uri
		cmd = tea.Batch(cmd, tea.Tick(listPollInterval, func(time.Time) tea.Msg { return listPollMsg{uri: uri} }))
	}
	return m, cmd
}

// followCursor keeps the cursor on the playing track while the top page lists
// the playing context. It stops following once the user moves the cursor
// away and resumes when force is set or the cursor is back on the followed
// track.
func (m *Model) followCursor(force bool) {
	p := m.page()
	showsOrder := m.showsOrder()
	if p.kind != pageTracks || p.filter != "" || (m.listURI() == "" && !showsOrder) || m.listURI() != m.contextURI() {
		return
	}
	// A held track is the one on its way out while the next loads: following
	// it would pull the cursor back from a track the user just started.
	if m.trackHeld && !force {
		return
	}
	rows := m.rows()
	onFollowed := m.followURI != "" && p.cursor < len(rows) && rows[p.cursor].uri == m.followURI
	// The followed track can leave the list, as one added to the playlist a
	// filtered list leaves out does. The cursor was not moved off it then:
	// it lost its row, and following carries on.
	if m.followURI != "" && !m.navigated && !slices.ContainsFunc(rows, func(r row) bool { return r.uri == m.followURI }) {
		onFollowed = true
	}
	if !force && !onFollowed && (m.followURI != "" || m.navigated) {
		return
	}
	cur := m.currentURI()
	at := slices.IndexFunc(rows, func(r row) bool { return r.uri == cur })
	// The play order can hold a track twice: there the playing one is the
	// entry after those played.
	if i := m.orderPosition(); showsOrder && i < len(rows) && rows[i].uri == cur {
		at = i
	}
	if at < 0 {
		return
	}
	p.cursor, m.followURI = at, cur
	centerOn(at, &p.offset, m.listHeight())
}

// listChanged marks the listing of uri as changed by a write: it is loaded
// again now if a page shows it, else the next time one does.
func (m *Model) listChanged(uri string) tea.Cmd {
	ls := m.lists[uri]
	if ls == nil {
		return nil // never loaded, nothing to refresh
	}
	ls.stale, ls.stalls = true, 0
	if !slices.Contains(m.watchedLists(), uri) {
		return nil
	}
	return m.fetchList(uri)
}
