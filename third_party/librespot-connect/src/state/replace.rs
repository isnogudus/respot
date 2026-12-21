//! respot: replacing the items of a playing list of tracks.

use std::collections::{HashMap, HashSet};

use rand::Rng;

use crate::{
    core::Error,
    protocol::{context_track::ContextTrack, player::ProvidedTrack},
    state::{
        ConnectState, context::ContextType, metadata::Metadata, provider::IsProvider,
    },
};

impl ConnectState {
    /// Replaces the items of the context without interrupting it. The item
    /// playing keeps playing, even when `uris` lacks it, and the context goes
    /// on with what `uris` holds after it. Shuffled, the order played so far
    /// and the order to come are kept: items gone drop out and new ones are
    /// mixed into what is still to come. Queued tracks stay.
    pub fn replace_tracks(&mut self, uris: &[String]) -> Result<(), Error> {
        let context_uri = self.context_uri().clone();
        let mut natural: Vec<ProvidedTrack> = Vec::with_capacity(uris.len());
        for uri in uris {
            let track = ContextTrack {
                uri: Some(uri.clone()),
                ..Default::default()
            };
            match self.context_to_provided_track(
                &track,
                Some(&context_uri),
                Some(natural.len()),
                None,
                None,
            ) {
                Ok(track) => natural.push(track),
                Err(why) => error!("couldn't take {uri} into the list: {why}"),
            }
        }
        // Where an uri stands in the new items; the first place, if it has
        // several.
        let mut place: HashMap<String, usize> = HashMap::with_capacity(natural.len());
        for (i, track) in natural.iter().enumerate() {
            place.entry(track.uri.clone()).or_insert(i);
        }

        let current = self.current_track(|t| t.as_ref().cloned());
        let ctx = self.get_context(ContextType::Default)?;
        let shuffled = ctx.tracks.is_shuffled();
        let old: Vec<String> = ctx.tracks.iter().map(|t| t.uri.clone()).collect();

        // How much of the old order is played: up to the item playing, or up
        // to the one before it when a queued track plays.
        let last_played = current
            .iter()
            .chain(self.player().prev_tracks.iter().rev())
            .find(|t| t.is_context());
        let played = last_played
            .and_then(|last| {
                ctx.tracks
                    .iter()
                    .position(|t| t.uid == last.uid)
                    .or_else(|| ctx.tracks.iter().position(|t| t.uri == last.uri))
            })
            .map_or(0, |at| at + 1);
        let (done, upcoming) = old.split_at(played);

        let (order, next) = if shuffled {
            let kept = |uris: &[String]| -> Vec<ProvidedTrack> {
                uris.iter()
                    .filter_map(|uri| place.get(uri))
                    .map(|&at| natural[at].clone())
                    .collect()
            };
            let mut order = kept(done);
            let next = order.len();
            let mut rest = kept(upcoming);
            let known: HashSet<&String> = old.iter().collect();
            let mut rng = rand::rng();
            for track in natural.iter().filter(|t| !known.contains(&t.uri)) {
                let at = rng.random_range(0..=rest.len());
                rest.insert(at, track.clone());
            }
            order.append(&mut rest);
            (Some(order), next)
        } else {
            // Go on behind the item last played. When it is gone, go on with
            // the first of the old items after it that is still there.
            let next = done
                .last()
                .and_then(|uri| place.get(uri))
                .map(|at| at + 1)
                .or_else(|| upcoming.iter().find_map(|uri| place.get(uri).copied()))
                .unwrap_or(if played > 0 { natural.len() } else { 0 });
            (None, next)
        };

        // The items already played and the one playing say where they stand
        // in the new items; the ones gone drop out of what was played.
        let player = self.player_mut();
        player
            .prev_tracks
            .retain(|t| !t.is_context() || place.contains_key(&t.uri));
        for track in player.prev_tracks.iter_mut().filter(|t| t.is_context()) {
            if let Some(&at) = place.get(&track.uri) {
                track.set_context_index(at);
            }
        }
        let mut current_at = None;
        if let Some(track) = player.track.as_mut().filter(|t| t.is_context()) {
            current_at = place.get(&track.uri).copied();
            if let Some(at) = current_at {
                track.set_context_index(at);
            }
        }
        if let Some(at) = current_at {
            self.update_current_index(|i| i.track = at as u32);
        }

        let ctx = self.get_context_mut(ContextType::Default)?;
        match order {
            Some(order) => ctx.tracks.set_shuffled(order, natural),
            None => ctx.tracks = natural.into(),
        }
        ctx.index.track = next as u32;

        self.fill_up_context = ContextType::Default;
        self.clear_next_tracks();
        self.fill_up_next_tracks()?;
        self.update_restrictions();

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        protocol::{
            connect::Device,
            player::{ContextPlayerOptions, PlayerState},
        },
        state::context::StateContext,
    };
    use protobuf::MessageField;

    const CONTEXT: &str = "spotify:web-api";

    fn uri(name: char) -> String {
        // a track id is 22 base62 characters
        format!("spotify:track:{}{name}", "0".repeat(21))
    }

    fn uris(names: &str) -> Vec<String> {
        names.chars().map(uri).collect()
    }

    fn names(tracks: &[ProvidedTrack]) -> String {
        tracks
            .iter()
            .map(|t| t.uri.chars().last().unwrap())
            .collect()
    }

    /// A state that plays `playing` of the list `list`.
    fn playing(list: &str, playing: char, shuffle: bool) -> ConnectState {
        let mut state = ConnectState::default();
        state.request.device = MessageField::some(Device {
            player_state: MessageField::some(PlayerState {
                context_uri: CONTEXT.into(),
                options: MessageField::some(ContextPlayerOptions::default()),
                ..Default::default()
            }),
            ..Default::default()
        });
        let tracks: Vec<ProvidedTrack> = uris(list)
            .iter()
            .enumerate()
            .map(|(i, uri)| {
                let track = ContextTrack {
                    uri: Some(uri.clone()),
                    ..Default::default()
                };
                state
                    .context_to_provided_track(&track, Some(CONTEXT), Some(i), None, None)
                    .unwrap()
            })
            .collect();
        state.context = Some(StateContext {
            tracks: tracks.into(),
            metadata: Default::default(),
            restrictions: None,
            index: Default::default(),
        });
        let at = list.chars().position(|c| c == playing).unwrap();
        state.set_current_track(at).unwrap();
        state.reset_playback_to_position(Some(at)).unwrap();
        if shuffle {
            state.set_shuffle(true);
            state.shuffle_new().unwrap();
        }
        state
    }

    fn current(state: &ConnectState) -> char {
        state.current_track(|t| t.uri.chars().last().unwrap())
    }

    #[test]
    fn the_list_goes_on_with_the_new_items() {
        let mut state = playing("abcde", 'b', false);
        state.replace_tracks(&uris("axbycz")).unwrap();
        assert_eq!(current(&state), 'b');
        assert_eq!(names(state.next_tracks()), "ycz");
        assert_eq!(names(&state.player().prev_tracks), "a");
        assert_eq!(state.player().index.track, 2);
    }

    #[test]
    fn an_item_that_is_gone_keeps_playing() {
        let mut state = playing("abcde", 'b', false);
        state.replace_tracks(&uris("xade")).unwrap();
        assert_eq!(current(&state), 'b');
        // c is gone too, so it goes on with d
        assert_eq!(names(state.next_tracks()), "de");
        assert_eq!(names(&state.player().prev_tracks), "a");
    }

    #[test]
    fn nothing_follows_when_nothing_is_left() {
        let mut state = playing("abc", 'b', false);
        state.replace_tracks(&uris("xy")).unwrap();
        assert_eq!(current(&state), 'b');
        assert_eq!(names(state.next_tracks()), "");
    }

    #[test]
    fn queued_tracks_stay() {
        let mut state = playing("abc", 'a', false);
        let queued = ProvidedTrack {
            uri: uri('q'),
            ..Default::default()
        };
        state.add_to_queue(queued, true);
        state.replace_tracks(&uris("acd")).unwrap();
        assert_eq!(names(state.next_tracks()), "qcd");
    }

    #[test]
    fn a_shuffled_order_is_kept() {
        let mut state = playing("abcdefgh", 'c', true);
        // play two more
        state.next_track().unwrap();
        state.next_track().unwrap();
        let before = names(state.next_tracks());
        let played = names(&state.player().prev_tracks);
        let now = current(&state);

        // one of the upcoming goes, two come
        let gone = before.chars().next().unwrap();
        let list: String = "abcdefgh".chars().filter(|c| *c != gone).collect();
        state.replace_tracks(&uris(&format!("{list}xy"))).unwrap();

        assert_eq!(current(&state), now);
        assert_eq!(names(&state.player().prev_tracks), played);
        let after = names(state.next_tracks());
        assert_eq!(after.len(), before.len() + 1);
        assert!(!after.contains(gone));
        assert!(after.contains('x') && after.contains('y'));
        // the old ones keep their order
        let old: String = after.chars().filter(|c| !"xy".contains(*c)).collect();
        assert_eq!(old, before[1..]);
    }

    #[test]
    fn unshuffling_brings_the_new_items_back_in_their_order() {
        let mut state = playing("abcd", 'b', true);
        state.replace_tracks(&uris("abcde")).unwrap();
        state.handle_shuffle(false).unwrap();
        assert_eq!(current(&state), 'b');
        assert_eq!(names(state.next_tracks()), "cde");
    }
}
