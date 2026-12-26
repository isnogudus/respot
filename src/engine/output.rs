//! The audio output. librespot opens its output once, when the player is
//! made, and panics when the device does not answer: a DAC that is switched
//! off takes the player's thread with it, and the session that looks fine
//! never plays again. Here the device is opened when playback starts and let
//! go when it stops, so each start meets the output that is there by then,
//! and one that fails is an error the player pauses on.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};

use librespot_playback::audio_backend::{Sink, SinkError, SinkResult};
use librespot_playback::convert::Converter;
use librespot_playback::decoder::AudioPacket;

thread_local! {
    static OPENING: Cell<bool> = const { Cell::new(false) };
}

/// Whether this thread is opening the audio output. A panic in there is
/// caught and reported, so the panic hook has nothing to print.
pub fn opening() -> bool {
    OPENING.with(Cell::get)
}

/// An output that is only open while something plays.
pub(super) struct Output<O, F> {
    open: O,
    failed: F,
    sink: Option<Box<dyn Sink>>,
}

impl<O, F> Output<O, F>
where
    O: FnMut() -> Box<dyn Sink>,
    F: FnMut(&str),
{
    /// `open` opens the device and may panic; `failed` is told why a start
    /// did not work.
    pub(super) fn new(open: O, failed: F) -> Self {
        Self {
            open,
            failed,
            sink: None,
        }
    }

    fn opened(&mut self) -> SinkResult<Box<dyn Sink>> {
        OPENING.with(|opening| opening.set(true));
        let sink = catch_unwind(AssertUnwindSafe(|| (self.open)()));
        OPENING.with(|opening| opening.set(false));
        sink.map_err(|panic| {
            let why = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("the audio output did not open");
            SinkError::ConnectionRefused(why.to_string())
        })
    }
}

impl<O, F> Sink for Output<O, F>
where
    O: FnMut() -> Box<dyn Sink>,
    F: FnMut(&str),
{
    fn start(&mut self) -> SinkResult<()> {
        if self.sink.is_none() {
            self.sink = Some(
                self.opened()
                    .inspect_err(|e| (self.failed)(&e.to_string()))?,
            );
        }
        let started = self.sink.as_mut().map_or(Ok(()), |sink| sink.start());
        if let Err(e) = &started {
            self.sink = None;
            (self.failed)(&e.to_string());
        }
        started
    }

    fn stop(&mut self) -> SinkResult<()> {
        // The device is let go: the next start opens what is there then.
        match self.sink.take() {
            Some(mut sink) => sink.stop(),
            None => Ok(()),
        }
    }

    fn write(&mut self, packet: AudioPacket, converter: &mut Converter) -> SinkResult<()> {
        let Some(sink) = self.sink.as_mut() else {
            return Err(SinkError::NotConnected("no audio output is open".into()));
        };
        let written = sink.write(packet, converter);
        if let Err(e) = &written {
            self.sink = None;
            (self.failed)(&e.to_string());
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Quiet;

    impl Sink for Quiet {
        fn write(&mut self, _: AudioPacket, _: &mut Converter) -> SinkResult<()> {
            Ok(())
        }
    }

    #[test]
    fn a_device_that_does_not_open_is_an_error_and_the_next_start_tries_again() {
        let opens = Rc::new(Cell::new(0));
        let said = Rc::new(RefCell::new(Vec::new()));
        let (count, heard) = (opens.clone(), said.clone());
        let mut output = Output::new(
            move || {
                count.set(count.get() + 1);
                assert!(opening());
                if count.get() == 1 {
                    // What librespot does when the device is gone.
                    std::panic::resume_unwind(Box::new("unplugged".to_string()));
                }
                Box::new(Quiet) as Box<dyn Sink>
            },
            move |why: &str| heard.borrow_mut().push(why.to_string()),
        );

        assert!(output.start().is_err());
        assert!(!opening());
        assert_eq!(said.borrow().len(), 1);
        assert!(said.borrow()[0].contains("unplugged"));

        assert!(output.start().is_ok());
        assert_eq!(opens.get(), 2);
    }

    #[test]
    fn the_device_is_let_go_when_playback_stops() {
        let opens = Rc::new(Cell::new(0));
        let count = opens.clone();
        let mut output = Output::new(
            move || {
                count.set(count.get() + 1);
                Box::new(Quiet) as Box<dyn Sink>
            },
            |_: &str| {},
        );
        output.start().unwrap();
        output.start().unwrap();
        assert_eq!(opens.get(), 1, "open while it plays");
        output.stop().unwrap();
        output.start().unwrap();
        assert_eq!(opens.get(), 2);
    }
}
