//! The user's camera order and hidden cameras in the tray panel.

/// Sorts `items` into the user's order; cameras not in it yet follow, by name.
pub fn sort_cameras<T>(items: &mut [T], order: &[String], id: impl Fn(&T) -> &str, name: impl Fn(&T) -> &str) {
    items.sort_by_cached_key(|c| {
        let pos = order.iter().position(|o| o == id(c)).unwrap_or(usize::MAX);
        (pos, name(c).to_lowercase())
    });
}

/// The new order after the camera at `from` was dropped at place `to` in the panel. `all` is
/// every camera in the current order, `visible` the ones the panel shows; hidden cameras keep
/// their place next to their neighbours. `saved` ids of cameras that are away are kept at the end.
pub fn moved(all: &[String], visible: &[String], saved: &[String], from: usize, to: usize) -> Vec<String> {
    let mut out: Vec<String> = all.to_vec();
    if let (Some(cam), Some(target)) = (visible.get(from), visible.get(to)) {
        if cam != target {
            out.retain(|c| c != cam);
            let at = out.iter().position(|c| c == target).unwrap_or(out.len());
            // moving down lands after the camera it was dropped on, moving up before it
            out.insert(if to > from { at + 1 } else { at }, cam.clone());
        }
    }
    let away: Vec<String> = saved.iter().filter(|s| !out.contains(s)).cloned().collect();
    out.extend(away);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.chars().map(|c| c.to_string()).collect()
    }

    #[test]
    fn saved_order_first_then_new_cameras_by_name() {
        let mut cams = vec![("1", "Yard"), ("2", "door"), ("3", "Attic"), ("4", "Garage")];
        sort_cameras(&mut cams, &["4".into(), "gone".into(), "1".into()], |c| c.0, |c| c.1);
        assert_eq!(cams.iter().map(|c| c.0).collect::<String>(), "4132");
        sort_cameras(&mut cams, &[], |c| c.0, |c| c.1);
        assert_eq!(cams.iter().map(|c| c.1).collect::<Vec<_>>(), ["Attic", "door", "Garage", "Yard"]);
    }

    #[test]
    fn dropping_a_camera_moves_it() {
        let all = v("abcd");
        assert_eq!(moved(&all, &all, &[], 0, 2), v("bcad"));
        assert_eq!(moved(&all, &all, &[], 3, 0), v("dabc"));
        assert_eq!(moved(&all, &all, &[], 1, 1), all);
        assert_eq!(moved(&all, &all, &[], 9, 1), all);
    }

    #[test]
    fn hidden_and_away_cameras_are_kept() {
        // b is hidden, z is not connected to this console right now
        assert_eq!(moved(&v("abcd"), &v("acd"), &v("azb"), 0, 1), v("bcadz"));
        assert_eq!(moved(&v("abcd"), &v("acd"), &v("azb"), 2, 0), v("dabcz"));
    }
}
