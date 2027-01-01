//! Which game a recording is from, as far as it can be told.

/// The game of a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Game {
    AcRally,
    IRacing,
    /// RBR, or a file that does not show where it is from.
    Other,
}

impl Game {
    /// By the file's `extension` in lower case, and by whether it has a
    /// channel of a given name.
    #[must_use]
    pub fn of(extension: Option<&str>, has_channel: impl Fn(&str) -> bool) -> Self {
        match extension {
            Some("ibt") => Self::IRacing,
            Some("csv") => Self::AcRally,
            _ if has_channel("g_force_x") || has_channel("car_pos_x") => Self::AcRally,
            _ => Self::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_is_told_by_the_file_or_its_channels() {
        let of = |extension, channel: &str| Game::of(Some(extension), |name| name == channel);
        assert_eq!(of("ibt", "Speed"), Game::IRacing);
        assert_eq!(of("csv", "Speed"), Game::AcRally);
        assert_eq!(of("ld", "car_pos_x"), Game::AcRally);
        assert_eq!(of("ld", "speed"), Game::Other);
        assert_eq!(Game::of(None, |_| false), Game::Other);
    }
}
