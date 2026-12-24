use crate::wav::RATE;

const fn ms(ms: usize) -> usize {
    ms * RATE as usize / 1000
}

/// How much of the recording before the trigger measures the room noise.
const NOISE: usize = ms(250);
/// How long after the trigger the pulse can start. Normal mode takes up to 200 ms.
const SEARCH: usize = ms(300);
/// How far the match must stand above the best match found in the noise.
const OVER_NOISE: f64 = 3.0;

/// Returns the index at which `pulse` starts, at or after `trigger`, or `None`
/// if nothing there stands clearly above the noise before the trigger.
pub fn find(recording: &[f32], pulse: &[f32], trigger: usize) -> Option<usize> {
    let pulse = &pulse[..pulse.len().min(ms(50))];
    if trigger < NOISE || recording.len() < trigger + SEARCH {
        return None;
    }
    // A matched filter. The slope of the pulse is the pulse a quarter wave on,
    // so matching both, scaled alike, ignores the phase that the speaker and
    // the microphone add.
    let plain: Vec<f64> = pulse.iter().map(|&x| x.into()).collect();
    let mut slope: Vec<f64> = plain.windows(2).map(|w| w[1] - w[0]).collect();
    slope.push(0.0);
    let energy = |v: &[f64]| v.iter().map(|x| x * x).sum::<f64>();
    let scale = (energy(&plain) / energy(&slope)).sqrt();

    let segment = &recording[trigger - NOISE..trigger + SEARCH];
    let mean = segment.iter().map(|&x| f64::from(x)).sum::<f64>() / segment.len() as f64;
    let score = |at: usize| {
        let heard = recording[at..].iter().map(|&x| f64::from(x) - mean);
        let pairs = heard.zip(&plain).zip(&slope);
        let (a, b) = pairs.fold((0.0, 0.0), |(a, b), ((x, p), s)| (a + x * p, b + x * s));
        f64::hypot(a, b * scale)
    };

    // The noise is measured only where the whole match ends before the trigger.
    let quiet = trigger - NOISE..=trigger - pulse.len();
    let noise = quiet.map(score).fold(0.0, f64::max);
    let last = trigger + SEARCH - pulse.len();
    let (at, best) =
        (trigger..=last).map(|at| (at, score(at))).max_by(|a, b| a.1.total_cmp(&b.1))?;
    // A match that is still rising at the end of the search is not a peak.
    (best > OVER_NOISE * noise && at < last).then_some(at)
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_the_pulse_or_says_nothing() {
        // A hum at another frequency stands in for the room.
        let mut room: Vec<f32> = (0..48_000).map(|i| 0.001 * (i as f32 / 7.0).sin()).collect();
        // 10 ms of 200 Hz.
        let pulse: Vec<f32> = (0..480).map(|i| (i as f32 * 0.02618).sin()).collect();
        assert_eq!(super::find(&room, &pulse, 24_000), None);
        // Upside down, as a change of phase would leave it.
        room[25_000..].iter_mut().zip(&pulse).for_each(|(out, x)| *out -= 0.01 * x);
        assert!(super::find(&room, &pulse, 24_000).unwrap().abs_diff(25_000) < 60);
    }
}
