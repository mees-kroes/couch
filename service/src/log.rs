//! One line per event on standard error, which systemd keeps. Callers pass their own words only:
//! never an address, a header, a name or text that came from upstream.
pub fn note(line: &str) {
    #[cfg(test)]
    tests::record(line);
    eprintln!("{line}");
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;

    thread_local! {
        static CAPTURED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    }

    pub(crate) fn record(line: &str) {
        CAPTURED.with(|slot| {
            if let Some(lines) = slot.borrow_mut().as_mut() {
                lines.push(line.to_owned());
            }
        });
    }

    /// Runs `work` while capturing every `note` line emitted on this thread.
    pub(crate) fn capture<Out>(work: impl FnOnce() -> Out) -> (Out, Vec<String>) {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                CAPTURED.with(|slot| {
                    *slot.borrow_mut() = None;
                });
            }
        }
        CAPTURED.with(|slot| {
            *slot.borrow_mut() = Some(Vec::new());
        });
        let _guard = Guard;
        let out = work();
        let lines = CAPTURED.with(|slot| slot.borrow_mut().take().unwrap_or_default());
        (out, lines)
    }
}
