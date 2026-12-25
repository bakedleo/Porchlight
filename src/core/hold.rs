//! What keeps a camera window where it is while the mouse has it: from the press on its picture
//! to the end of the drag, no restack and no slide moves it. What it missed comes afterwards.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Stage {
    #[default]
    Free,
    /// The button is down on the picture; nothing has moved yet.
    Pressed,
    /// Windows was asked to move the window, and has not begun.
    Starting,
    /// Windows moves or resizes it (until the app has dealt with the result).
    Moving,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Hold {
    stage: Stage,
    /// It should have moved meanwhile.
    missed: bool,
}

impl Hold {
    /// `slid`: the press stopped it on its way to its place.
    pub fn press(&mut self, slid: bool) {
        *self = Hold { stage: Stage::Pressed, missed: slid };
    }

    /// The mouse went far enough: Windows is asked to move the window.
    pub fn start(&mut self) {
        self.stage = Stage::Starting;
    }

    /// Windows begins to move or resize it.
    pub fn moving(&mut self) {
        self.stage = Stage::Moving;
    }

    /// The app has dealt with the move.
    pub fn end(&mut self) {
        *self = Hold::default();
    }

    /// Button up, or the mouse went to another window. True: it has to go to its place now.
    pub fn release(&mut self) -> bool {
        self.free_from(Stage::Pressed)
    }

    /// Windows has dealt with the request to move it. True: it did not begin (the button was up
    /// already), and the window has to go to its place now.
    pub fn asked(&mut self) -> bool {
        self.free_from(Stage::Starting)
    }

    fn free_from(&mut self, stage: Stage) -> bool {
        self.stage == stage && std::mem::take(self).missed
    }

    pub fn is_moving(&self) -> bool {
        self.stage == Stage::Moving
    }

    /// Whether a restack leaves the window alone. `captured`: it has the mouse; a press without
    /// that is over, even if nobody said so.
    pub fn keeps(&mut self, captured: bool) -> bool {
        match self.stage {
            Stage::Free => return false,
            Stage::Pressed if !captured => {
                self.end();
                return false;
            }
            _ => self.missed = true,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_leaves_nothing_behind() {
        let mut h = Hold::default();
        assert!(!h.keeps(true));
        h.press(false);
        assert!(!h.release(), "nothing was missed");
        assert_eq!(h, Hold::default());
        assert!(!h.release(), "button up and lost capture both come");
    }

    #[test]
    fn a_pressed_window_stays_and_goes_to_its_place_afterwards() {
        let mut h = Hold::default();
        h.press(false);
        assert!(h.keeps(true) && h.keeps(true));
        assert!(h.release());
        assert!(!h.keeps(true));
        // a slide that the press stopped has to go on, too
        h.press(true);
        assert!(h.release());
        h.press(false);
        assert!(!h.release(), "the last press is forgotten");
    }

    #[test]
    fn held_until_the_end_of_a_drag() {
        let mut h = Hold::default();
        h.press(false);
        h.start();
        // giving the mouse to Windows is no release
        assert!(!h.release());
        assert!(h.keeps(false));
        h.moving();
        assert!(!h.asked() && !h.release());
        assert!(h.is_moving() && h.keeps(false));
        h.end();
        assert_eq!(h, Hold::default());
    }

    #[test]
    fn a_move_that_did_not_begin() {
        let mut h = Hold::default();
        h.press(true);
        h.start();
        assert!(h.asked());
        assert_eq!(h, Hold::default());
    }

    #[test]
    fn a_drag_that_the_app_has_dealt_with_already() {
        let mut h = Hold::default();
        h.press(true);
        h.start();
        h.moving();
        h.end();
        assert!(!h.asked());
    }

    #[test]
    fn never_stuck_without_the_mouse() {
        let mut h = Hold::default();
        h.press(true);
        assert!(!h.keeps(false));
        assert_eq!(h, Hold::default());
    }

    #[test]
    fn an_edge_needs_no_press() {
        let mut h = Hold::default();
        h.moving();
        assert!(h.is_moving() && h.keeps(false));
        h.end();
        assert!(!h.is_moving() && !h.keeps(true));
    }
}
