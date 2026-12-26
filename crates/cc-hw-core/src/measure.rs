//! What sessions and the computer use right now.

/// What a session runs outside of jobs, so nobody booked it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loose {
    pub cores: f64,
    pub gpu: f64,
    pub vram: f64,
}

/// What a session uses: in its own cgroup and in its jobs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Use {
    /// CPU threads.
    pub cores: f64,
    /// Percent of the GPU.
    pub gpu: f64,
    /// GB of VRAM.
    pub vram: f64,
    /// GB of RAM of the programs it started.
    pub ram: f64,
    /// Its biggest program.
    pub what: String,
    /// Seconds that program has been running.
    pub age: f64,
    pub loose: Loose,
}

/// What the computer has left.
#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    /// GB of RAM that can still be taken.
    pub avail: f64,
    pub total: f64,
    /// Percent of the last 10 s in which everything waited for RAM.
    pub pressure: f64,
    /// Percent the GPU is busy.
    pub gpu: f64,
    /// The program of the user (of no session) that uses the GPU most, and its percent.
    pub user: (String, f64),
    /// GB of VRAM in use.
    pub vram: f64,
    /// None when the card has no VRAM of its own, or there is no card.
    pub vram_total: Option<f64>,
    /// GB of RAM all jobs together hold.
    pub jobs: f64,
    /// The cap on that as it is set right now; none without a cap.
    pub cap: Option<f64>,
}

/// What was reached or passed in a fifth of the time, from (amount, seconds): a short burst does
/// not count, and neither does the time a script only waits for something.
pub fn mostly(samples: &[(f64, f64)]) -> f64 {
    let mut rest = samples.iter().map(|(_, seconds)| seconds).sum::<f64>() / 5.0;
    let mut sorted: Vec<(f64, f64)> = samples.to_vec();
    sorted.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    for (amount, seconds) in sorted {
        rest -= seconds;
        if rest <= 0.0 {
            return amount;
        }
    }
    0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_of_a_fifth_of_the_time() {
        // A script that waits 90% of the time and builds with 8 threads in between: 0, not 8.
        assert_eq!(mostly(&[(8.0, 1.0), (0.0, 9.0)]), 0.0);
        // A game that loads with 16 threads for 5 s and then runs with 6: 6, not 16.
        assert_eq!(mostly(&[(16.0, 5.0), (6.0, 60.0)]), 6.0);
        // A build that uses 8 threads a third of the time: 8.
        assert_eq!(mostly(&[(8.0, 10.0), (1.0, 20.0)]), 8.0);
        assert_eq!(mostly(&[]), 0.0);
    }
}
