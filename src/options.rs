// Generation options and guardrails

use crate::error::{Error, Result};
use crate::ffi;

/// How the model picks each token.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sampling {
    /// Always the most likely token: the same prompt and history give the
    /// same output.
    Greedy,
    /// A random token among the `k` most likely ones.
    TopK {
        /// How many of the most likely tokens to sample from, at least 1.
        k: usize,
        /// A random seed. The framework applies it on a best-effort basis:
        /// the same seed does not guarantee the same output.
        seed: Option<u64>,
    },
    /// A random token among the most likely ones whose probabilities add up to
    /// `probability_threshold` (nucleus sampling).
    TopP {
        /// The cumulative probability, from 0.0 to 1.0.
        probability_threshold: f64,
        /// A random seed. The framework applies it on a best-effort basis:
        /// the same seed does not guarantee the same output.
        seed: Option<u64>,
    },
}

/// Options for one request. Fields left `None` let the system choose.
///
/// The framework stops at `maximum_response_tokens` without saying so: a
/// response cut there looks like a complete one.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GenerationOptions {
    /// How the model picks each token.
    pub sampling: Option<Sampling>,
    /// The sampling temperature, at least 0.0.
    pub temperature: Option<f64>,
    /// The most tokens the response may have, at least 1.
    pub maximum_response_tokens: Option<usize>,
}

impl GenerationOptions {
    /// Options with greedy sampling and nothing else set.
    pub fn greedy() -> Self {
        Self {
            sampling: Some(Sampling::Greedy),
            ..Self::default()
        }
    }

    /// The options as the bridge's arguments, after checking the values that
    /// the framework would otherwise trap on.
    pub(crate) fn to_raw(self) -> Result<RawOptions> {
        let mut raw = RawOptions::default();
        match self.sampling {
            None => {}
            Some(Sampling::Greedy) => raw.sampling_mode = ffi::sampling::GREEDY,
            Some(Sampling::TopK { k, seed }) => {
                if k == 0 {
                    return Err(Error::invalid_input("top-k sampling needs k of at least 1"));
                }
                raw.sampling_mode = ffi::sampling::TOP_K;
                raw.top_k = isize::try_from(k)
                    .map_err(|_| Error::invalid_input("top-k sampling's k is too large"))?;
                raw.set_seed(seed);
            }
            Some(Sampling::TopP {
                probability_threshold,
                seed,
            }) => {
                if !(0.0..=1.0).contains(&probability_threshold) {
                    return Err(Error::invalid_input(
                        "the probability threshold must be from 0.0 to 1.0",
                    ));
                }
                raw.sampling_mode = ffi::sampling::PROBABILITY_THRESHOLD;
                raw.probability_threshold = probability_threshold;
                raw.set_seed(seed);
            }
        }
        if let Some(temperature) = self.temperature {
            if !temperature.is_finite() || temperature < 0.0 {
                return Err(Error::invalid_input(
                    "the temperature must be a finite number of at least 0.0",
                ));
            }
            raw.has_temperature = true;
            raw.temperature = temperature;
        }
        if let Some(maximum) = self.maximum_response_tokens {
            if maximum == 0 {
                return Err(Error::invalid_input(
                    "the maximum response tokens must be at least 1",
                ));
            }
            raw.maximum_response_tokens = isize::try_from(maximum)
                .map_err(|_| Error::invalid_input("the maximum response tokens is too large"))?;
        }
        Ok(raw)
    }
}

/// [`GenerationOptions`] as the bridge's arguments.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RawOptions {
    pub sampling_mode: i32,
    pub top_k: isize,
    pub probability_threshold: f64,
    pub has_seed: bool,
    pub seed: u64,
    pub has_temperature: bool,
    pub temperature: f64,
    /// 0 sets no maximum.
    pub maximum_response_tokens: isize,
}

impl Default for RawOptions {
    fn default() -> Self {
        Self {
            sampling_mode: ffi::sampling::SYSTEM,
            top_k: 0,
            probability_threshold: 0.0,
            has_seed: false,
            seed: 0,
            has_temperature: false,
            temperature: 0.0,
            maximum_response_tokens: 0,
        }
    }
}

impl RawOptions {
    fn set_seed(&mut self, seed: Option<u64>) {
        if let Some(seed) = seed {
            self.has_seed = true;
            self.seed = seed;
        }
    }
}

/// The guardrails a session applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Guardrails {
    /// The framework's default guardrails.
    #[default]
    Default,
    /// Guardrails that allow transforming sensitive source text, for example
    /// summarizing or checking it. Apple applies them only to text output: a
    /// request with a JSON schema keeps the default guardrails.
    PermissiveContentTransformations,
}

impl Guardrails {
    pub(crate) fn to_raw(self) -> i32 {
        match self {
            Self::Default => ffi::guardrails::DEFAULT,
            Self::PermissiveContentTransformations => {
                ffi::guardrails::PERMISSIVE_CONTENT_TRANSFORMATIONS
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    #[test]
    fn default_options_set_nothing() {
        let raw = GenerationOptions::default().to_raw().unwrap();
        assert_eq!(raw.sampling_mode, ffi::sampling::SYSTEM);
        assert!(!raw.has_seed);
        assert!(!raw.has_temperature);
        assert_eq!(raw.maximum_response_tokens, 0);
    }

    #[test]
    fn options_map_to_the_bridge_arguments() {
        let raw = GenerationOptions {
            sampling: Some(Sampling::TopK {
                k: 40,
                seed: Some(7),
            }),
            temperature: Some(0.0),
            maximum_response_tokens: Some(256),
        }
        .to_raw()
        .unwrap();
        assert_eq!(raw.sampling_mode, ffi::sampling::TOP_K);
        assert_eq!(raw.top_k, 40);
        assert!(raw.has_seed);
        assert_eq!(raw.seed, 7);
        assert!(raw.has_temperature);
        assert_eq!(raw.temperature, 0.0);
        assert_eq!(raw.maximum_response_tokens, 256);

        let greedy = GenerationOptions::greedy().to_raw().unwrap();
        assert_eq!(greedy.sampling_mode, ffi::sampling::GREEDY);
    }

    #[test]
    fn values_the_framework_traps_on_are_refused() {
        let refused = [
            GenerationOptions {
                sampling: Some(Sampling::TopK { k: 0, seed: None }),
                ..GenerationOptions::default()
            },
            GenerationOptions {
                sampling: Some(Sampling::TopP {
                    probability_threshold: 1.5,
                    seed: None,
                }),
                ..GenerationOptions::default()
            },
            GenerationOptions {
                sampling: Some(Sampling::TopP {
                    probability_threshold: f64::NAN,
                    seed: None,
                }),
                ..GenerationOptions::default()
            },
            GenerationOptions {
                temperature: Some(-0.1),
                ..GenerationOptions::default()
            },
            GenerationOptions {
                temperature: Some(f64::INFINITY),
                ..GenerationOptions::default()
            },
            GenerationOptions {
                maximum_response_tokens: Some(0),
                ..GenerationOptions::default()
            },
        ];
        for options in refused {
            let error = options.to_raw().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{options:?}");
        }
    }
}
