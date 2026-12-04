use std::cmp::Ordering;

use super::objects::{NestedKind, STACK_DISTANCE, TempKind, TempOsuObj};

pub(super) fn stacking(hit_objects: &mut [TempOsuObj], stack_threshold: f64) {
    let mut extended_start_idx = 0;
    let Some(extended_end_idx) = hit_objects.len().checked_sub(1) else {
        return;
    };

    for i in (1..=extended_end_idx).rev() {
        let mut n = i;
        let mut obj_i_idx = i;

        if hit_objects[obj_i_idx].stack_height != 0 || hit_objects[obj_i_idx].is_spinner() {
            continue;
        }

        if hit_objects[obj_i_idx].is_circle() {
            while let Some(next_n) = n.checked_sub(1) {
                n = next_n;
                if hit_objects[n].is_spinner() {
                    continue;
                }
                if f64::from(
                    hit_objects[obj_i_idx].start_time as i32 - hit_objects[n].end_time() as i32,
                ) > stack_threshold
                {
                    break;
                }
                if n < extended_start_idx {
                    hit_objects[n].stack_height = 0;
                    extended_start_idx = n;
                }
                if hit_objects[n].is_slider()
                    && hit_objects[n]
                        .end_pos()
                        .distance(hit_objects[obj_i_idx].pos)
                        < STACK_DISTANCE
                {
                    let offset =
                        hit_objects[obj_i_idx].stack_height - hit_objects[n].stack_height + 1;
                    let n_end = hit_objects[n].end_pos();
                    for obj_j in &mut hit_objects[(n + 1)..=i] {
                        if n_end.distance(obj_j.pos) < STACK_DISTANCE {
                            obj_j.stack_height -= offset;
                        }
                    }
                    break;
                }
                if hit_objects[n].pos.distance(hit_objects[obj_i_idx].pos) < STACK_DISTANCE {
                    hit_objects[n].stack_height = hit_objects[obj_i_idx].stack_height + 1;
                    obj_i_idx = n;
                }
            }
        } else if hit_objects[obj_i_idx].is_slider() {
            while let Some(next_n) = n.checked_sub(1) {
                n = next_n;
                if hit_objects[n].is_spinner() {
                    continue;
                }
                if hit_objects[obj_i_idx].start_time - hit_objects[n].start_time > stack_threshold {
                    break;
                }
                if hit_objects[n]
                    .end_pos()
                    .distance(hit_objects[obj_i_idx].pos)
                    < STACK_DISTANCE
                {
                    hit_objects[n].stack_height = hit_objects[obj_i_idx].stack_height + 1;
                    obj_i_idx = n;
                }
            }
        }
    }
}

pub(super) fn old_stacking(hit_objects: &mut [TempOsuObj], stack_threshold: f64) {
    for i in 0..hit_objects.len() {
        if hit_objects[i].stack_height != 0 && !hit_objects[i].is_slider() {
            continue;
        }
        let mut start_time = hit_objects[i].end_time();
        let pos2 = match &hit_objects[i].kind {
            TempKind::Circle | TempKind::Spinner { .. } => hit_objects[i].pos,
            TempKind::Slider(slider) => if slider.repeat_count().is_multiple_of(2) {
                slider.tail_pos()
            } else {
                slider
                    .nested_objects
                    .iter()
                    .find(|n| n.kind == NestedKind::Repeat)
                    .map(|n| n.pos)
            }
            .unwrap_or(hit_objects[i].pos),
        };
        let mut slider_stack = 0;
        let pos_i = hit_objects[i].pos;
        for j in (i + 1)..hit_objects.len() {
            if hit_objects[j].start_time - stack_threshold > start_time {
                break;
            }
            if hit_objects[j].pos.distance(pos_i) < STACK_DISTANCE {
                hit_objects[i].stack_height += 1;
                start_time = hit_objects[j].start_time;
            } else if hit_objects[j].pos.distance(pos2) < STACK_DISTANCE {
                slider_stack += 1;
                hit_objects[j].stack_height -= slider_stack;
                start_time = hit_objects[j].start_time;
            }
        }
    }
}

pub(super) fn csharp_sort_by<T, F>(keys: &mut [T], cmp: F)
where
    F: Fn(&T, &T) -> Ordering,
{
    if keys.len() >= 2 {
        let depth = 2 * keys.len().ilog2();
        intro_sort(keys, 0, keys.len() - 1, depth, &cmp);
    }
}

fn swap_if_greater<T, F>(keys: &mut [T], cmp: &F, a: usize, b: usize)
where
    F: Fn(&T, &T) -> Ordering,
{
    if a != b && cmp(&keys[a], &keys[b]).is_gt() {
        keys.swap(a, b);
    }
}

fn intro_sort<T, F>(keys: &mut [T], lo: usize, mut hi: usize, mut depth_limit: u32, cmp: &F)
where
    F: Fn(&T, &T) -> Ordering,
{
    while hi > lo {
        let size = hi - lo + 1;
        if size <= 16 {
            match size {
                1 => {}
                2 => swap_if_greater(keys, cmp, lo, hi),
                3 => {
                    swap_if_greater(keys, cmp, lo, hi - 1);
                    swap_if_greater(keys, cmp, lo, hi);
                    swap_if_greater(keys, cmp, hi - 1, hi);
                }
                _ => {
                    for i in lo..hi {
                        let shift = keys[lo..=i]
                            .iter()
                            .rev()
                            .take_while(|curr| cmp(&keys[i + 1], curr).is_lt())
                            .count();
                        keys[i + 1 - shift..=i + 1].rotate_right(1);
                    }
                }
            }
            break;
        }
        if depth_limit == 0 {
            let n = hi - lo + 1;
            for i in (1..=n / 2).rev() {
                down_heap(keys, i, n, lo, cmp);
            }
            for i in (2..=n).rev() {
                keys.swap(lo, lo + i - 1);
                down_heap(keys, 1, i - 1, lo, cmp);
            }
            break;
        }
        depth_limit -= 1;
        let mid = lo + (hi - lo) / 2;
        swap_if_greater(keys, cmp, lo, mid);
        swap_if_greater(keys, cmp, lo, hi);
        swap_if_greater(keys, cmp, mid, hi);
        keys.swap(mid, hi - 1);
        let mut left = lo;
        let mut right = hi - 1;
        let pivot = right;
        while left < right {
            while {
                left += 1;
                cmp(&keys[left], &keys[pivot]).is_lt()
            } {}
            while {
                right -= 1;
                cmp(&keys[pivot], &keys[right]).is_lt()
            } {}
            if left >= right {
                break;
            }
            keys.swap(left, right);
        }
        keys.swap(left, hi - 1);
        intro_sort(keys, left + 1, hi, depth_limit, cmp);
        hi = left - 1;
    }
}

fn down_heap<T, F>(keys: &mut [T], mut i: usize, n: usize, lo: usize, cmp: &F)
where
    F: Fn(&T, &T) -> Ordering,
{
    while i <= n / 2 {
        let mut child = 2 * i;
        if child < n && cmp(&keys[lo + child - 1], &keys[lo + child]).is_lt() {
            child += 1;
        }
        if !cmp(&keys[lo + i - 1], &keys[lo + child - 1]).is_lt() {
            break;
        }
        keys.swap(lo + i - 1, lo + child - 1);
        i = child;
    }
}
