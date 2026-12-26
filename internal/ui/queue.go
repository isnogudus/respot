package ui

import (
	"context"
	"errors"
	"slices"

	tea "github.com/charmbracelet/bubbletea"

	"github.com/isnogudus/respot/internal/api"
)

// queueMsg answers asking the daemon for the play order.
type queueMsg struct {
	q   *api.Queue
	err error
}

func (m Model) fetchQueue() tea.Cmd {
	if m.queueUnavailable {
		return nil
	}
	c := m.client
	return func() tea.Msg {
		ctx, cancel := context.WithTimeout(context.Background(), requestTimeout)
		defer cancel()
		q, err := c.Queue(ctx)
		return queueMsg{q: q, err: err}
	}
}

func (m Model) applyQueue(msg queueMsg) (tea.Model, tea.Cmd) {
	switch {
	case errors.Is(msg.err, api.ErrQueueUnavailable):
		m.queueUnavailable, m.queue = true, nil
	case msg.err == nil:
		m.queue = msg.q
	}
	if !m.showsOrder() {
		return m, nil
	}
	m.clampCursor()
	m.followCursor(false)
	return m, m.fetchLiked()
}

// showsOrder reports whether the top page lists the daemon's play order: Now
// playing does while nothing plays from a context, as a list of tracks
// started elsewhere, which only the daemon knows.
func (m Model) showsOrder() bool {
	return m.page().nowPlaying() && m.contextURI() == ""
}

// orderRows lists the play order as the daemon last gave it: the tracks
// played, the playing one and those to come.
func (m Model) orderRows() []row {
	q := m.queue
	if q == nil {
		return nil
	}
	entries := slices.Clone(q.Prev)
	if q.Current != nil {
		entries = append(entries, *q.Current)
	}
	entries = append(entries, q.Next...)
	rows := make([]row, len(entries))
	for i, e := range entries {
		it := &api.ContextTrackItem{URI: e.URI, Track: e.Track}
		rows[i] = row{kind: rowTrack, label: trackTitle(*it), uri: it.URI, track: it, index: i}
	}
	return rows
}

// orderPosition is where the playing track sits in the play order.
func (m Model) orderPosition() int {
	if m.queue == nil {
		return 0
	}
	return len(m.queue.Prev)
}

// playOrderRow plays the play order again from r on. The daemon takes no
// jump within what it plays, so it is given the listed tracks as a list of
// their own.
func (m Model) playOrderRow(r row) (tea.Model, tea.Cmd) {
	uris := addableURIs(m.rowsOf(m.page()))
	if !isAddable(r.uri) || len(uris) == 0 {
		m.setErr(errors.New("this entry cannot be played from here"))
		return m, nil
	}
	m.followURI, m.navigated = r.uri, false
	c, skipTo := m.client, r.uri
	return m, m.action(func(ctx context.Context) error {
		err := c.PlayList(ctx, uris, skipTo)
		if errors.Is(err, api.ErrPlayListUnavailable) {
			return errors.New("the daemon cannot play from a track of the play order")
		}
		return err
	})
}

// syncQueue asks for the play order again when the playing track is not the
// one it names: the daemon raises the queue event for that too, but an
// older one without it still shows a queued track this way.
func (m Model) syncQueue() tea.Cmd {
	cur := m.currentURI()
	if cur == "" || (m.queue != nil && m.queue.Current != nil && m.queue.Current.URI == cur) {
		return nil
	}
	return m.fetchQueue()
}

// fromQueue reports whether the playing track is an entry of the user's
// queue rather than of the context, which plays on after it.
func (m Model) fromQueue() bool {
	q := m.queue
	return q != nil && q.Current != nil && q.Current.Provider == "queue" && q.Current.URI == m.currentURI()
}

// queuedFrom names where respot queued the playing track from, or "".
func (m Model) queuedFrom() string {
	return m.queueOrigins[m.currentURI()]
}

// noteQueued remembers where tracks were queued from, to say so while they
// play.
func (m *Model) noteQueued(from string, uris ...string) {
	if from == "" {
		return
	}
	if m.queueOrigins == nil {
		m.queueOrigins = map[string]string{}
	}
	for _, uri := range uris {
		m.queueOrigins[uri] = from
	}
}

// pageName names the top page as the place a track was queued from.
func (m Model) pageName() string {
	p := m.page()
	switch {
	case p.nowPlaying() && m.fromQueue():
		return ""
	case p.nowPlaying():
		return m.contextName()
	case len(p.sets) > 0:
		return m.listName(p)
	}
	return p.title
}

// playingFrom says where the playing track comes from: its context, or the
// queue and the context that plays on after it.
func (m Model) playingFrom() string {
	name := m.contextName()
	if !m.fromQueue() {
		if name == "" {
			return ""
		}
		return "from " + name
	}
	s := "from the queue"
	if from := m.queuedFrom(); from != "" {
		s += " (" + from + ")"
	}
	if name != "" {
		s += ", then " + name
	}
	return s
}

// nowPlayingLabel is the Now playing title with where the track comes from.
func (m Model) nowPlayingLabel() string {
	label := "Now playing"
	switch name := m.contextName(); {
	case m.fromQueue() && name != "":
		label += " · queue, then " + name
	case m.fromQueue():
		label += " · queue"
	case name != "":
		label += " · " + name
	}
	return label
}
