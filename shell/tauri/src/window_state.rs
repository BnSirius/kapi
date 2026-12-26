//! Window lifecycle as a pure state machine: the program lives in the tray, the window (and its
//! WebKit processes) only while the user looks at it. No Tauri types here.
//!
//! Callers feed [`Input`]s and execute the returned [`Action`]s outside any lock.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// Tray "Aç", icon click, or a second launch.
    Show,
    /// "Yeniden dene" on a local error page.
    Retry,
    /// The worker that asked the core for a login code finished.
    FetchDone,
    /// 7.4c: the first-run wizard finished and the normal core is installed: move an open window
    /// on to the app. No window (the user closed it meanwhile) means nothing to do.
    SetupFinished,
    /// The webview window was destroyed (user closed it).
    WindowDestroyed,
    /// Tray "Tray'den çık": leave the program (the core service keeps running).
    Quit,
    /// Tauri asks whether the event loop may end. `programmatic` is true when the program itself
    /// called exit (Tauri passes an exit code then), false when the last window went away.
    ExitRequested { programmatic: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    /// Start the background worker that obtains a login code (and starts the core if needed).
    Fetch,
    /// Bring the existing window to the front.
    Focus,
    /// Show the fetched result: create the window, or navigate the existing one.
    Present,
    /// Leave the event loop now.
    Exit,
    AllowExit,
    PreventExit,
}

#[derive(Debug)]
pub struct WindowState {
    window: bool,
    fetching: bool,
    /// The user still wants a window when the fetch finishes (closing during a retry clears it).
    wanted: bool,
    quitting: bool,
    /// Without a tray icon (or in development) closing the last window ends the program.
    exit_with_last_window: bool,
}

impl WindowState {
    pub fn new(exit_with_last_window: bool) -> Self {
        Self {
            window: false,
            fetching: false,
            wanted: false,
            quitting: false,
            exit_with_last_window,
        }
    }

    /// The tray could not be started: the window is then the only way to reach the program.
    pub fn set_exit_with_last_window(&mut self, value: bool) {
        self.exit_with_last_window = value;
    }

    #[cfg(test)]
    pub fn has_window(&self) -> bool {
        self.window
    }

    pub fn apply(&mut self, input: Input) -> Action {
        match input {
            Input::Show if self.quitting => Action::None,
            Input::Show => {
                self.wanted = true;
                if self.fetching {
                    Action::None
                } else if self.window {
                    Action::Focus
                } else {
                    self.fetching = true;
                    Action::Fetch
                }
            }
            Input::Retry if self.quitting || self.fetching => Action::None,
            Input::Retry => {
                self.wanted = true;
                self.fetching = true;
                Action::Fetch
            }
            Input::SetupFinished if self.quitting || self.fetching || !self.window => Action::None,
            Input::SetupFinished => {
                self.wanted = true;
                self.fetching = true;
                Action::Fetch
            }
            Input::FetchDone => {
                self.fetching = false;
                if self.quitting || !self.wanted {
                    Action::None
                } else {
                    self.window = true;
                    Action::Present
                }
            }
            Input::WindowDestroyed => {
                self.window = false;
                self.wanted = false;
                Action::None
            }
            Input::Quit => {
                self.quitting = true;
                Action::Exit
            }
            Input::ExitRequested { programmatic } => {
                if programmatic || self.quitting || self.exit_with_last_window {
                    Action::AllowExit
                } else {
                    Action::PreventExit
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    use Input::*;

    fn tray_mode() -> WindowState {
        WindowState::new(false)
    }

    #[test]
    fn show_fetches_once_then_presents() {
        let mut s = tray_mode();
        assert_eq!(s.apply(Show), Fetch);
        assert_eq!(s.apply(Show), None, "coalesced while opening");
        assert_eq!(s.apply(FetchDone), Present);
        assert!(s.has_window());
        assert_eq!(s.apply(Show), Focus);
    }

    #[test]
    fn closing_returns_to_tray_only_and_reopens() {
        let mut s = tray_mode();
        s.apply(Show);
        s.apply(FetchDone);
        assert_eq!(s.apply(WindowDestroyed), None);
        assert!(!s.has_window());
        assert_eq!(
            s.apply(ExitRequested {
                programmatic: false
            }),
            PreventExit,
            "last window closed: keep running in the tray"
        );
        assert_eq!(s.apply(Show), Fetch, "a fresh window is built");
    }

    #[test]
    fn quit_exits_and_blocks_further_work() {
        let mut s = tray_mode();
        s.apply(Show);
        assert_eq!(s.apply(Quit), Exit);
        assert_eq!(s.apply(FetchDone), None, "no window after quit");
        assert_eq!(s.apply(Show), None);
        assert_eq!(s.apply(Retry), None);
        assert_eq!(s.apply(ExitRequested { programmatic: true }), AllowExit);
        assert_eq!(
            s.apply(ExitRequested {
                programmatic: false
            }),
            AllowExit
        );
    }

    #[test]
    fn programmatic_exit_is_always_allowed() {
        assert_eq!(
            tray_mode().apply(ExitRequested { programmatic: true }),
            AllowExit
        );
    }

    #[test]
    fn retry_refetches_into_the_open_window() {
        let mut s = tray_mode();
        s.apply(Show);
        s.apply(FetchDone); // error page shown
        assert_eq!(s.apply(Retry), Fetch);
        assert_eq!(s.apply(Retry), None, "double click");
        assert_eq!(s.apply(FetchDone), Present);
    }

    #[test]
    fn a_finished_wizard_moves_an_open_window_on_and_never_reopens_a_closed_one() {
        let mut s = tray_mode();
        s.apply(Show);
        s.apply(FetchDone); // wizard page shown
        assert_eq!(s.apply(SetupFinished), Fetch);
        assert_eq!(s.apply(SetupFinished), None, "already fetching");
        assert_eq!(s.apply(FetchDone), Present);
        // the window was closed while the service was being installed
        s.apply(WindowDestroyed);
        assert_eq!(s.apply(SetupFinished), None);
        assert!(!s.has_window());
        // and after quit nothing happens either
        let mut s = tray_mode();
        s.apply(Show);
        s.apply(FetchDone);
        s.apply(Quit);
        assert_eq!(s.apply(SetupFinished), None);
    }

    #[test]
    fn closing_the_window_during_a_retry_cancels_the_presentation() {
        let mut s = tray_mode();
        s.apply(Show);
        s.apply(FetchDone);
        s.apply(Retry);
        s.apply(WindowDestroyed);
        assert_eq!(s.apply(FetchDone), None);
        // A new show during a fetch re-arms it.
        let mut s = tray_mode();
        s.apply(Show);
        s.apply(FetchDone);
        s.apply(Retry);
        s.apply(WindowDestroyed);
        assert_eq!(s.apply(Show), None, "fetch still running");
        assert_eq!(s.apply(FetchDone), Present);
    }

    #[test]
    fn without_a_tray_the_last_window_ends_the_program() {
        let mut s = WindowState::new(true);
        s.apply(Show);
        s.apply(FetchDone);
        s.apply(WindowDestroyed);
        assert_eq!(
            s.apply(ExitRequested {
                programmatic: false
            }),
            AllowExit
        );
        let mut s = tray_mode();
        s.set_exit_with_last_window(true);
        assert_eq!(
            s.apply(ExitRequested {
                programmatic: false
            }),
            AllowExit
        );
    }

    #[test]
    fn closing_during_initial_show_cancels_the_presentation() {
        let mut s = tray_mode();
        assert_eq!(s.apply(Show), Fetch);
        assert_eq!(s.apply(WindowDestroyed), None);
        assert_eq!(s.apply(FetchDone), None);
        assert!(!s.has_window());
    }

    #[test]
    fn quit_while_fetching_blocks_presentation_and_allows_exit() {
        let mut s = tray_mode();
        assert_eq!(s.apply(Show), Fetch);
        assert_eq!(s.apply(Quit), Exit);
        assert_eq!(s.apply(FetchDone), None);
        assert!(!s.has_window());
        assert_eq!(
            s.apply(ExitRequested {
                programmatic: false
            }),
            AllowExit
        );
    }
}
