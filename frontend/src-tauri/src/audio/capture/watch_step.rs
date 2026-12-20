//! What the computer sound capture does at each check (`core_audio`): kept
//! apart from the macOS code so it is tested everywhere.

/// What the stream does at a check
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Nothing,
    /// The capture made again
    Restart,
    /// The processes heard one by one first (`core_audio::probe_processes`)
    Probe,
}

/// At a check: `bad` the sound came as non-numbers, `moved` the output device
/// changed, `asked` a test asked for a restart; `nan_restarts` restarts made
/// for non-numbers on this output device, `probed` its processes were heard
/// (or are being heard), `may` a restart is allowed now (not too soon, not too
/// many). Non-numbers that stay after one restart on the same output: the
/// processes are heard before anything else is done.
pub(crate) fn step(bad: bool, moved: bool, asked: bool, nan_restarts: u32, probed: bool, may: bool) -> Step {
    if !(bad || moved || asked) || !may {
        Step::Nothing
    } else if bad && !moved && nan_restarts >= 1 && !probed {
        Step::Probe
    } else {
        Step::Restart
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_numbers_that_stay_after_a_restart_have_the_processes_heard_first() {
        // Nothing wrong, or not allowed yet: nothing
        assert_eq!(step(false, false, false, 0, false, true), Step::Nothing);
        assert_eq!(step(true, false, false, 1, false, false), Step::Nothing);
        // First non-numbers on this output: made again as before
        assert_eq!(step(true, false, false, 0, false, true), Step::Restart);
        // Still non-numbers after that: the processes are heard
        assert_eq!(step(true, false, false, 1, false, true), Step::Probe);
        // Once heard: restarts as before (up to the limit)
        assert_eq!(step(true, false, false, 2, true, true), Step::Restart);
        // Another output device: made again on it, no probe
        assert_eq!(step(true, true, false, 3, false, true), Step::Restart);
        assert_eq!(step(false, true, false, 0, true, true), Step::Restart);
        assert_eq!(step(false, false, true, 0, false, true), Step::Restart);
    }
}
