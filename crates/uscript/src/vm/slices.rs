//! Ticking chosen actors less often: an actor in a slice group is ticked on every `every`-th frame
//! only, and is then handed the whole time that passed. The host chooses the actors (see
//! `p2game::ai::far_tick`); with none chosen every actor ticks every frame with the frame's time.

use super::{ObjId, Vm};

#[derive(Default)]
pub struct TickSlices {
    every: u32,
    frame: u64,
    /// Per object: 0 = ticks every frame, else the group it is ticked with.
    group: Vec<u32>,
    /// Per object: time of the frames it was left out of.
    owed: Vec<f32>,
}

impl TickSlices {
    /// The time to tick `a` with in this frame, or `None` to leave it out.
    pub(super) fn take(&mut self, a: ObjId, dt: f32) -> Option<f32> {
        if self.owed.is_empty() {
            return Some(dt);
        }
        let g = self.group.get(a).copied().unwrap_or(0);
        if g != 0 && (self.frame + g as u64) % self.every as u64 != 0 {
            self.owed[a] += dt;
            return None;
        }
        Some(dt + self.owed.get_mut(a).map(std::mem::take).unwrap_or(0.0))
    }

    pub(super) fn next_frame(&mut self) {
        self.frame += 1;
    }

    /// Replaces the sliced actors: `(actor, group)`; actors of a group tick in the same frame.
    /// Time already owed is kept, and paid on the actor's next tick.
    fn set(&mut self, every: u32, actors: &[(ObjId, ObjId)]) {
        self.every = every.max(1);
        self.group.fill(0);
        for &(a, g) in actors {
            if self.group.len() <= a {
                self.group.resize(a + 1, 0);
                self.owed.resize(a + 1, 0.0);
            }
            self.group[a] = g as u32 + 1;
        }
    }

    /// Objects from `n` on were dropped.
    pub(super) fn truncate(&mut self, n: usize) {
        self.group.truncate(n);
        self.owed.truncate(n);
    }
}

impl Vm {
    /// See [`TickSlices`]; applies from the next `tick_world`.
    pub fn set_tick_slices(&mut self, every: u32, actors: &[(ObjId, ObjId)]) {
        self.tick_slices.set(every, actors);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sliced_actors_get_all_the_time_in_fewer_ticks() {
        let mut s = TickSlices::default();
        assert_eq!(s.take(7, 0.5), Some(0.5), "nothing sliced");
        s.set(3, &[(1, 4), (2, 4)]);
        let (mut ticks, mut total) = (0, 0.0);
        for _ in 0..30 {
            s.next_frame();
            let (a, b) = (s.take(1, 0.1), s.take(2, 0.1));
            assert_eq!(a, b, "one group ticks together");
            assert_eq!(s.take(0, 0.1), Some(0.1));
            if let Some(d) = a {
                ticks += 1;
                total += d;
            }
        }
        assert_eq!(ticks, 10);
        // Leaving the slice pays what is still owed.
        s.set(3, &[]);
        s.next_frame();
        total += s.take(1, 0.1).unwrap() - 0.1;
        assert!((total - 3.0).abs() < 1e-4, "{total}");
    }
}
