//! Press and hold. The toolbar shows the essentials, and holding a tool shows that tool's
//! options. This is the whole of a hold's timing and bookkeeping, with no browser in it, so the
//! host tests cover it; `web` feeds it the toolbar's pointer events and runs the timer.
//!
//! A hold is a press that rests on one button for [`HOLD_MS`]. It ends early when the pointer
//! comes up, wanders off or leaves the button. The click that the browser may send when a held
//! pointer is lifted belongs to the hold, and is swallowed, so opening a tool's options never
//! also toggles the tool. Not every browser sends that click, so the next press forgets it.

/// How long a press rests on a button before its options open (milliseconds).
pub const HOLD_MS: i32 = 400;

/// How far a resting press may roll and still be a hold (CSS pixels).
pub const SLOP: f64 = 10.0;

/// The toolbar buttons that show options when held, and the menu each one opens.
pub const HOLDS: [(&str, &str); 3] = [
    ("eraser", "eraserMenu"),
    ("textBtn", "textMenu"),
    ("dashBtn", "dashMenu"),
];

/// Every menu of the toolbar, with the button it opens under: the ones a click opens and the
/// ones a hold opens. One list, so that whatever opens a menu, the same things close it (a
/// press on the board, Escape, another menu opening).
pub const MENUS: [(&str, &str); 10] = [
    ("shapeBtn", "shapeMenu"),
    ("styleBtn", "styleMenu"),
    ("widthBtn", "widthMenu"),
    ("headBtn", "headMenu"),
    ("routeBtn", "routeMenu"),
    ("dashBtn", "dashMenu"),
    ("gridBtn", "gridMenu"),
    ("colorBtn", "colorMenu"),
    ("eraser", "eraserMenu"),
    ("textBtn", "textMenu"),
];

/// The menu that holding `button` opens.
pub fn menu_of(button: &str) -> Option<&'static str> {
    HOLDS.iter().find(|(b, _)| *b == button).map(|(_, m)| *m)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Press {
    button: &'static str,
    menu: &'static str,
    pointer: i32,
    x: f64,
    y: f64,
    ticket: u32,
}

/// The state of the toolbar's holds: at most one press is waiting at a time.
#[derive(Debug, Default)]
pub struct Hold {
    /// The press that is waiting to become a hold.
    press: Option<Press>,
    /// Every press takes the next ticket, so a timer that outlived its press opens nothing.
    tickets: u32,
    /// A hold has opened its menu, and the click that may follow its release is still to come.
    fired: bool,
}

impl Hold {
    /// A pointer went down on the toolbar: on `button`, or on none. `primary` is the main
    /// button of a mouse, a finger or a pen's tip. When the button has options, the answer is
    /// the ticket to hand to [`Hold::fire`] once [`HOLD_MS`] has passed.
    pub fn press(
        &mut self,
        button: Option<&str>,
        pointer: i32,
        primary: bool,
        x: f64,
        y: f64,
    ) -> Option<u32> {
        self.fired = false;
        self.press = None;
        let (button, menu) = HOLDS
            .iter()
            .copied()
            .find(|(b, _)| primary && Some(*b) == button)?;
        self.tickets = self.tickets.wrapping_add(1);
        self.press = Some(Press {
            button,
            menu,
            pointer,
            x,
            y,
            ticket: self.tickets,
        });
        Some(self.tickets)
    }

    /// The pointer moved, and `over` is the button now under it. True when that gave the
    /// waiting press up: it rolled further than [`SLOP`], or it is over something else.
    pub fn moved(&mut self, pointer: i32, over: Option<&str>, x: f64, y: f64) -> bool {
        let Some(p) = self.press.filter(|p| p.pointer == pointer) else {
            return false;
        };
        let gone = over != Some(p.button) || (x - p.x).hypot(y - p.y) > SLOP;
        if gone {
            self.press = None;
        }
        gone
    }

    /// The pointer came up, was cancelled or left the toolbar. True when a press was waiting.
    pub fn release(&mut self, pointer: i32) -> bool {
        let waiting = self.press.is_some_and(|p| p.pointer == pointer);
        if waiting {
            self.press = None;
        }
        waiting
    }

    /// The wait is over for the press that took `ticket`. When that press is still down, the
    /// answer is its button and the menu to open, once.
    pub fn fire(&mut self, ticket: u32) -> Option<(&'static str, &'static str)> {
        let p = self.press.filter(|p| p.ticket == ticket)?;
        self.press = None;
        self.fired = true;
        Some((p.button, p.menu))
    }

    /// A click reached the toolbar; `by_pointer` is false for one made with the keyboard. True
    /// when it is the tail of a hold that has already opened its menu, and must do nothing.
    pub fn swallow(&mut self, by_pointer: bool) -> bool {
        std::mem::take(&mut self.fired) && by_pointer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(h: &mut Hold, button: &str) -> Option<(&'static str, &'static str)> {
        let t = h.press(Some(button), 1, true, 100.0, 20.0)?;
        h.fire(t)
    }

    #[test]
    fn the_wait_is_the_approved_four_tenths_of_a_second() {
        assert_eq!(HOLD_MS, 400);
    }

    #[test]
    fn each_tool_with_options_opens_its_own_menu_and_no_other_button_holds() {
        assert_eq!(menu_of("eraser"), Some("eraserMenu"));
        assert_eq!(menu_of("textBtn"), Some("textMenu"));
        assert_eq!(menu_of("dashBtn"), Some("dashMenu"));
        assert_eq!(
            menu_of("colorBtn"),
            None,
            "the colour button opens on a tap, with no hold"
        );
        assert_eq!(menu_of("penBtn"), None);
        for (i, (b, m)) in HOLDS.iter().enumerate() {
            assert!(
                HOLDS.iter().skip(i + 1).all(|(b2, m2)| b != b2 && m != m2),
                "{b} and {m} are listed once"
            );
        }
        let mut h = Hold::default();
        assert_eq!(held(&mut h, "eraser"), Some(("eraser", "eraserMenu")));
        assert_eq!(held(&mut h, "textBtn"), Some(("textBtn", "textMenu")));
        assert_eq!(held(&mut h, "dashBtn"), Some(("dashBtn", "dashMenu")));
        for b in ["penBtn", "undo", "shapeBtn", "eraserMenu", ""] {
            assert_eq!(
                h.press(Some(b), 1, true, 0.0, 0.0),
                None,
                "{b} has nothing to hold for"
            );
        }
        assert_eq!(
            h.press(None, 1, true, 0.0, 0.0),
            None,
            "a press on the bar itself"
        );
    }

    #[test]
    fn a_menu_that_a_hold_opens_is_one_of_the_menus_that_close() {
        for pair in HOLDS {
            assert!(
                MENUS.contains(&pair),
                "{pair:?} opens by a hold, so it must close like every menu"
            );
        }
        for (i, (b, m)) in MENUS.iter().enumerate() {
            assert!(
                MENUS.iter().skip(i + 1).all(|(b2, m2)| b != b2 && m != m2),
                "{b} and {m} are listed once"
            );
        }
    }

    #[test]
    fn a_hold_opens_its_menu_once() {
        let mut h = Hold::default();
        let t = h.press(Some("eraser"), 1, true, 100.0, 20.0).unwrap();
        assert_eq!(h.fire(t), Some(("eraser", "eraserMenu")));
        assert_eq!(h.fire(t), None, "the same wait cannot open it twice");
        assert!(!h.release(1), "nothing is waiting once it has fired");
    }

    #[test]
    fn a_tap_is_not_a_hold_and_its_click_goes_through() {
        let mut h = Hold::default();
        let t = h.press(Some("eraser"), 1, true, 100.0, 20.0).unwrap();
        assert!(h.release(1), "the timer is stopped");
        assert_eq!(h.fire(t), None, "a late timer opens nothing");
        assert!(
            !h.swallow(true),
            "the tap's click toggles the tool as before"
        );
    }

    #[test]
    fn only_the_main_button_holds() {
        let mut h = Hold::default();
        assert_eq!(
            h.press(Some("eraser"), 1, false, 100.0, 20.0),
            None,
            "a right or middle button"
        );
        assert!(!h.release(1));
    }

    #[test]
    fn the_click_that_ends_a_hold_is_swallowed_once() {
        let mut h = Hold::default();
        assert!(held(&mut h, "textBtn").is_some());
        h.release(1);
        assert!(h.swallow(true), "the click that the release sends");
        assert!(!h.swallow(true), "and only that one");
    }

    #[test]
    fn a_keyboard_click_is_never_swallowed() {
        let mut h = Hold::default();
        assert!(held(&mut h, "eraser").is_some());
        h.release(1);
        // this browser sent no click for the long press; Enter on the button comes next
        assert!(!h.swallow(false));
        assert!(!h.swallow(true), "and the hold is over by then");
    }

    #[test]
    fn the_next_press_forgets_a_hold_whose_click_never_came() {
        let mut h = Hold::default();
        assert!(held(&mut h, "eraser").is_some());
        h.release(1);
        // no click followed; now a plain tap on the same button
        h.press(Some("eraser"), 2, true, 100.0, 20.0).unwrap();
        assert!(h.release(2));
        assert!(!h.swallow(true), "the tap toggles the tool");
        // and a tap on a button with no options forgets it too
        assert!(held(&mut h, "eraser").is_some());
        assert_eq!(h.press(Some("penBtn"), 3, true, 0.0, 0.0), None);
        assert!(!h.swallow(true));
    }

    #[test]
    fn a_press_that_rolls_a_little_still_holds_and_one_that_wanders_does_not() {
        let mut h = Hold::default();
        let t = h.press(Some("eraser"), 1, true, 100.0, 20.0).unwrap();
        assert!(
            !h.moved(1, Some("eraser"), 106.0, 26.0),
            "a finger rolls as it rests"
        );
        assert!(
            !h.moved(7, Some("penBtn"), 500.0, 500.0),
            "another pointer is not this press"
        );
        assert_eq!(h.fire(t), Some(("eraser", "eraserMenu")));

        let t = h.press(Some("eraser"), 1, true, 100.0, 20.0).unwrap();
        assert!(
            h.moved(1, Some("eraser"), 100.0, 20.0 + SLOP + 0.5),
            "further than the slop"
        );
        assert_eq!(h.fire(t), None);
        assert!(
            !h.moved(1, Some("eraser"), 300.0, 20.0),
            "nothing is left to give up"
        );

        let t = h.press(Some("eraser"), 1, true, 100.0, 20.0).unwrap();
        assert!(
            h.moved(1, Some("undo"), 104.0, 20.0),
            "onto the next button"
        );
        assert_eq!(h.fire(t), None);

        let t = h.press(Some("eraser"), 1, true, 100.0, 20.0).unwrap();
        assert!(h.moved(1, None, 101.0, 20.0), "off the buttons");
        assert_eq!(h.fire(t), None);
        assert!(
            !h.swallow(true),
            "a hold that was given up swallows nothing"
        );
    }

    #[test]
    fn a_timer_that_outlived_its_press_opens_nothing() {
        let mut h = Hold::default();
        let old = h.press(Some("eraser"), 1, true, 100.0, 20.0).unwrap();
        h.release(1);
        let new = h.press(Some("textBtn"), 1, true, 140.0, 20.0).unwrap();
        assert_ne!(old, new);
        assert_eq!(h.fire(old), None, "the eraser's old timer");
        assert_eq!(h.fire(new), Some(("textBtn", "textMenu")));
        // a second finger on another button takes the hold over
        let a = h.press(Some("eraser"), 1, true, 100.0, 20.0).unwrap();
        let b = h.press(Some("dashBtn"), 2, true, 300.0, 20.0).unwrap();
        assert!(!h.release(1), "the first finger's press was replaced");
        assert_eq!(h.fire(a), None);
        assert_eq!(h.fire(b), Some(("dashBtn", "dashMenu")));
    }
}

/// What a tap on T does: with something selected it opens the text menu for the selection
/// (the selection and the tool stay); otherwise it flips the text tool.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextTap {
    OpenMenu,
    FlipTool,
}

pub fn text_tap(selected: bool, menu_open: bool) -> TextTap {
    if selected && !menu_open {
        TextTap::OpenMenu
    } else {
        TextTap::FlipTool
    }
}

#[cfg(test)]
mod text_tap_tests {
    use super::*;

    #[test]
    fn t_opens_its_menu_when_a_shape_is_selected_and_flips_the_tool_otherwise() {
        assert_eq!(text_tap(true, false), TextTap::OpenMenu);
        assert_eq!(text_tap(true, true), TextTap::FlipTool);
        assert_eq!(text_tap(false, false), TextTap::FlipTool);
    }
}
