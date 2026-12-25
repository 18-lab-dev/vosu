use crate::model::beatmap::BeatmapAttributes;

pub fn calculate_difficulty_peppy_stars(
    map_attrs: &BeatmapAttributes,
    object_count: i32,
    drain_len: i32,
) -> i32 {
    /*
     * WARNING: DO NOT TOUCH IF YOU DO NOT KNOW WHAT YOU ARE DOING
     *
     * Operations here are performed in extremely specific order,
     * the choice of using or not using locals is intentional,
     * and the casts with their ordering are intentional.
     * Every choice of the above factors is designed such that the generated code matches the code emitted by stable.
     * Being as close to stable matters for two reasons:
     * - to be able to provide the best conversion of stable scores into standardised scoring on unified leaderboards
     * - this function has secondary usage in the performance point algorithm for miss count estimation
     */

    let object_to_drain_ratio = if drain_len != 0 {
        ((f64::from(object_count) / f64::from(drain_len) * 8.0) as f32).clamp(0.0, 16.0)
    } else {
        16.0
    };

    ((f64::from(map_attrs.hp())
        + f64::from(map_attrs.od())
        + f64::from(map_attrs.cs())
        + f64::from(object_to_drain_ratio))
        / 38.0
        * 5.0)
        .round_ties_even() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Beatmap;

    /// The cases of osu!'s `DifficultyPeppyStarsTest`, all of ranked maps.
    #[test]
    fn peppy_stars_match_stable() {
        for (cs, hp, od, object_count, drain_len, expected) in [
            (3.0, 3.8, 4.0, 158, 80, 4),
            (3.4, 4.0, 4.0, 152, 80, 3),
            (3.7, 5.0, 5.0, 129, 80, 3),
            (3.4, 4.0, 4.0, 285, 150, 3),
            (3.4, 4.0, 4.0, 95, 50, 3),
        ] {
            let map = Beatmap {
                cs,
                hp,
                od,
                ..Default::default()
            };
            let stars = calculate_difficulty_peppy_stars(
                &map.attributes().build(),
                object_count,
                drain_len,
            );
            assert_eq!(stars, expected, "CS {cs}, HP {hp}, OD {od}");
        }
    }
}
