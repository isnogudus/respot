package api

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strconv"
	"time"
)

var (
	// ErrSearchDisabled is returned when the daemon does not search: it is
	// older than search, or search.enabled is off in its config.
	ErrSearchDisabled = errors.New("search is disabled")
	// ErrSearchQuery is returned for an empty or too long query.
	ErrSearchQuery = errors.New("the search query is empty or too long")
)

// SearchRateLimitedError is returned when Spotify rate limited the search.
type SearchRateLimitedError struct{ RetryAfter time.Duration }

func (e *SearchRateLimitedError) Error() string {
	if e.RetryAfter > 0 {
		return fmt.Sprintf("Spotify rate limited the search; try again in %s", e.RetryAfter.Round(time.Second))
	}
	return "Spotify rate limited the search; try again later"
}

// SearchPlaylist is a playlist found by a search.
type SearchPlaylist struct {
	URI           string  `json:"uri"`
	Name          string  `json:"name"`
	Description   string  `json:"description"`
	OwnerUsername string  `json:"owner_username"`
	ImageURL      *string `json:"image_url"`
}

// SearchPage is a page of search results. Total is Spotify's estimate, at
// most 1000.
type SearchPage[T any] struct {
	Total  int `json:"total"`
	Offset int `json:"offset"`
	Limit  int `json:"limit"`
	Items  []T `json:"items"`
}

// MaxSearchLimit is the most results one search request returns.
const MaxSearchLimit = 50

// SearchTracks finds tracks, most relevant first.
func (c *Client) SearchTracks(ctx context.Context, q string, offset, limit int) (*SearchPage[Track], error) {
	return search[Track](ctx, c, "tracks", q, offset, limit)
}

// SearchAlbums finds albums.
func (c *Client) SearchAlbums(ctx context.Context, q string, offset, limit int) (*SearchPage[LibraryAlbum], error) {
	return search[LibraryAlbum](ctx, c, "albums", q, offset, limit)
}

// SearchArtists finds artists.
func (c *Client) SearchArtists(ctx context.Context, q string, offset, limit int) (*SearchPage[LibraryArtist], error) {
	return search[LibraryArtist](ctx, c, "artists", q, offset, limit)
}

// SearchPlaylists finds playlists.
func (c *Client) SearchPlaylists(ctx context.Context, q string, offset, limit int) (*SearchPage[SearchPlaylist], error) {
	return search[SearchPlaylist](ctx, c, "playlists", q, offset, limit)
}

func search[T any](ctx context.Context, c *Client, kind, q string, offset, limit int) (*SearchPage[T], error) {
	v := url.Values{"q": {q}, "offset": {strconv.Itoa(offset)}, "limit": {strconv.Itoa(limit)}}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, c.base+"/search/"+kind+"?"+v.Encode(), nil)
	if err != nil {
		return nil, err
	}
	resp, err := c.http.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()

	switch resp.StatusCode {
	case http.StatusOK:
	case http.StatusNoContent:
		return nil, ErrNoSession
	case http.StatusNotFound:
		return nil, ErrSearchDisabled
	case http.StatusBadRequest:
		return nil, ErrSearchQuery
	case http.StatusTooManyRequests:
		secs, _ := strconv.Atoi(resp.Header.Get("Retry-After"))
		return nil, &SearchRateLimitedError{RetryAfter: time.Duration(secs) * time.Second}
	default:
		return nil, fmt.Errorf("search %s: %s", kind, resp.Status)
	}

	var page SearchPage[T]
	if err := json.NewDecoder(resp.Body).Decode(&page); err != nil {
		return nil, fmt.Errorf("decode search %s: %w", kind, err)
	}
	return &page, nil
}
