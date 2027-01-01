//! Recommender configuration loaded from built-in `recommender.toml` and optional override file.
//! All weights, thresholds, caps, and retention periods live in `recommender.toml` rather than inline in code.
use serde::{Deserialize, Serialize};

use crate::toml::{TomlEntry, TomlValue, parse_toml};

pub const DEFAULT_TOML: &str = include_str!("../../../recommender.toml");

#[derive(Debug, Clone, PartialEq)]
pub enum CinemaOnly {
    Hide,
    Multiplier(f64),
}

impl Serialize for CinemaOnly {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Hide => serializer.serialize_str("hide"),
            Self::Multiplier(val) => serializer.serialize_f64(*val),
        }
    }
}

impl<'de> Deserialize<'de> for CinemaOnly {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = CinemaOnly;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("\"hide\" or a number")
            }
            fn visit_str<E: serde::de::Error>(self, val: &str) -> Result<Self::Value, E> {
                if val == "hide" {
                    Ok(CinemaOnly::Hide)
                } else {
                    Err(E::custom("expected \"hide\""))
                }
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(CinemaOnly::Hide)
            }
            fn visit_f64<E: serde::de::Error>(self, val: f64) -> Result<Self::Value, E> {
                Ok(CinemaOnly::Multiplier(val))
            }
            fn visit_i64<E: serde::de::Error>(self, val: i64) -> Result<Self::Value, E> {
                Ok(CinemaOnly::Multiplier(val as f64))
            }
            fn visit_u64<E: serde::de::Error>(self, val: u64) -> Result<Self::Value, E> {
                Ok(CinemaOnly::Multiplier(val as f64))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RealStartConfig {
    pub min_minutes: u32,
    pub min_fraction: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletionConfig {
    pub episode_completed_fraction: f64,
    pub movie_finished_fraction: f64,
    pub short_movie_max_minutes: u32,
    pub short_movie_finished_fraction: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeedsConfig {
    pub movie_abandon_days: u32,
    pub movie_low_progress_max: f64,
    pub movie_mid_progress_max: f64,
    pub movie_high_progress_max: f64,
    pub movie_weight_low_active: f64,
    pub movie_weight_low_abandoned: f64,
    pub movie_weight_mid_active: f64,
    pub movie_weight_mid_abandoned: f64,
    pub movie_weight_high_active: f64,
    pub movie_weight_high_abandoned: f64,
    pub movie_weight_full: f64,
    pub movie_rewatch_multiplier: f64,
    pub movie_rewatch_cap: f64,

    pub series_episodes_band1_min: u32,
    pub series_episodes_band2_min: u32,
    pub series_episodes_band3_min: u32,
    pub series_episodes_band4_min: u32,
    pub series_weight_pilot: f64,
    pub series_weight_band1: f64,
    pub series_weight_band2: f64,
    pub series_weight_band3: f64,
    pub series_weight_band4: f64,
    pub series_weight_second_season: f64,
    pub series_binge_min_episodes: u32,
    pub series_binge_min_days: u32,
    pub series_binge_window_days: u32,
    pub series_binge_multiplier: f64,
    pub series_binge_cap: f64,
    pub series_abandon_days: u32,
    pub series_abandon_max_episodes: u32,

    pub recency_half_life_days: f64,
    pub recency_floor_weight: f64,
    pub recency_floor_series_min_table_weight: f64,
    pub saved_seed_weight: f64,
    pub saved_seed_decay_days: f64,
    pub min_weight: f64,
    pub max_seeds: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidatesConfig {
    pub seed_page2_min_weight: f64,
    pub similar_fallback_threshold: usize,
    pub similar_fallback_multiplier: f64,
    pub collection_next_min_seed_weight: f64,
    pub details_fetch_limit: usize,
    #[serde(default = "default_details_fetch_pool_reserve_max")]
    pub details_fetch_pool_reserve_max: usize,
    pub tmdb_cache_min_days: u32,
    pub tmdb_cache_max_days: u32,
    pub tmdb_max_requests_per_second: u32,
    pub discover_filler_top_genres: usize,
    #[serde(default = "default_discover_filler_min_votes")]
    pub discover_filler_min_votes: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoringConfig {
    pub weight_support: f64,
    pub weight_quality: f64,
    pub weight_freshness: f64,
    pub weight_popularity: f64,

    pub rank_band1_max: usize,
    pub rank_band2_max: usize,
    pub rank_band3_max: usize,
    pub rank_band4_max: usize,
    pub rank_factor_1_to_5: f64,
    pub rank_factor_6_to_10: f64,
    pub rank_factor_11_to_20: f64,
    pub rank_factor_21_to_40: f64,

    pub overlap_bonus_per_extra_seed: f64,
    pub overlap_bonus_cap: f64,
    pub support_saturation_k: f64,

    pub quality_m_movie: f64,
    pub quality_m_series: f64,
    pub quality_default_c: f64,
    pub quality_wr_min: f64,
    pub quality_wr_span: f64,

    pub freshness_recent_months: u32,
    pub freshness_mid_months: u32,
    pub freshness_recent_score: f64,
    pub freshness_mid_score: f64,

    pub jitter_amplitude: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailabilityConfig {
    pub cinema_only: CinemaOnly,
    #[serde(default = "default_home_release_fallback_months")]
    pub home_release_fallback_months: u32,
    pub theatrical_window_days: u32,
    pub theatrical_window_multiplier: f64,
    pub no_country_provider_multiplier: f64,
    pub failed_play_one_hide_days: u32,
    pub failed_play_one_after_multiplier: f64,
    pub failed_play_two_hide_days: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FiltersConfig {
    pub min_vote_count_movie: u32,
    pub min_vote_count_series: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RowsConfig {
    pub max_per_collection_per_row: usize,
    pub max_per_collection_per_page: usize,
    #[serde(default = "default_max_per_director_in_first_slots")]
    pub max_per_director_in_first_slots: usize,
    #[serde(default = "default_director_cap_slots")]
    pub director_cap_slots: usize,
    pub max_seed_share: f64,
    pub seed_share_cap_min_active_seeds: usize,
    pub row_gate_min_titles: usize,
    pub row_gate_min_score: f64,

    pub few_seeds_max: usize,
    pub few_seeds_personal_share: f64,

    pub for_you_size: usize,
    pub because_max_rows: usize,
    #[serde(default = "default_because_second_row_min_seeds")]
    pub because_second_row_min_seeds: usize,
    #[serde(default = "default_because_third_row_min_seeds")]
    pub because_third_row_min_seeds: usize,
    #[serde(default = "default_max_rows_after_continue")]
    pub max_rows_after_continue: usize,
    pub because_min_seed_weight: f64,
    pub because_max_age_days: u32,
    pub because_size: usize,
    pub film_tonight_size: usize,
    pub film_tonight_max_minutes: u32,
    pub film_tonight_min_wr: f64,
    pub series_to_start_size: usize,
    pub short_series_max_seasons: usize,
    pub short_series_boost: f64,
    pub popular_size: usize,
    pub picks_size: usize,
    pub cold_start_hero_min_wr: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContinueWatchingConfig {
    pub max_items: usize,
    pub movie_idle_days: u32,
    pub series_idle_days: u32,
    pub order_weight_recency: f64,
    pub order_recency_half_life_days: f64,
    pub order_weight_sweet_spot: f64,
    pub order_sweet_spot_min: f64,
    pub order_sweet_spot_max: f64,
    pub order_sweet_spot_other: f64,
    pub order_weight_binge: f64,
    #[serde(default = "default_order_binge_min_days")]
    pub order_binge_min_days: u32,
    #[serde(default = "default_order_binge_window_days")]
    pub order_binge_window_days: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeroConfig {
    pub continue_max_days: u32,
    pub continue_min_progress: f64,
    pub pick_min_wr: f64,
    pub repeat_cooldown_days: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoggingConfig {
    pub shown_retention_days: u32,
    #[serde(default = "default_failed_play_retention_days")]
    pub failed_play_retention_days: u32,
    #[serde(default = "default_why_rejected_max")]
    pub why_rejected_max: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShelvesConfig {
    pub size: usize,
    pub discover_pages: u32,
    pub details_per_shelf: usize,
    pub weight_quality: f64,
    pub weight_popularity: f64,
    pub weight_support: f64,
    pub jitter_amplitude: f64,
    pub liked_genre_count: usize,
    pub untried_genre_count: usize,
    pub untried_genre_rotate_days: u32,
    pub new_movie_days: u32,
    pub new_movie_min_votes: u32,
    pub new_series_days: u32,
    pub new_series_min_votes: u32,
    pub genre_movie_min_votes: u32,
    pub genre_movie_min_average: f64,
    pub genre_series_min_votes: u32,
    pub genre_series_min_average: f64,
    pub genre_niche_series_min_votes: u32,
    pub country_movie_min_votes: u32,
    pub country_series_min_votes: u32,
    pub short_films_min_minutes: u32,
    pub short_films_max_minutes: u32,
    pub short_films_min_votes: u32,
    pub short_films_min_average: f64,
    pub short_series_min_votes: u32,
    pub true_story_movie_min_votes: u32,
    pub true_story_movie_min_average: f64,
    pub true_story_series_min_votes: u32,
    pub classics_min_age_years: u32,
    pub classics_min_votes: u32,
    pub classics_min_average: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AskingConfig {
    pub size: usize,
    pub min_titles: usize,
    pub early_max_seeds: usize,
    pub max_known_titles: usize,
    pub country_count: usize,
    pub discover_pages: u32,
    pub country_discover_pages: u32,
    pub details_limit: usize,
    pub max_per_main_genre: usize,
    pub max_per_decade: usize,
    pub max_per_collection: usize,
    pub max_per_director: usize,
    pub title_shown_max_days: usize,
    pub title_cooldown_days: u32,
    pub row_shown_max_days: usize,
    pub row_cooldown_days: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartConfig {
    pub min_titles: usize,
    pub week_badge_limit: usize,
    pub refresh_after_days: u32,
    pub recent_years: u32,
}

fn default_details_fetch_pool_reserve_max() -> usize {
    75
}

fn default_discover_filler_min_votes() -> u32 {
    1500
}

fn default_home_release_fallback_months() -> u32 {
    12
}

fn default_max_per_director_in_first_slots() -> usize {
    1
}

fn default_director_cap_slots() -> usize {
    6
}

fn default_because_second_row_min_seeds() -> usize {
    10
}

fn default_because_third_row_min_seeds() -> usize {
    8
}

fn default_max_rows_after_continue() -> usize {
    18
}

fn default_shelves_config() -> ShelvesConfig {
    RecommenderConfig::default().shelves
}

fn default_asking_config() -> AskingConfig {
    RecommenderConfig::default().asking
}

fn default_chart_config() -> ChartConfig {
    RecommenderConfig::default().chart
}

fn default_order_binge_min_days() -> u32 {
    2
}

fn default_order_binge_window_days() -> u32 {
    7
}

fn default_failed_play_retention_days() -> u32 {
    365
}

fn default_why_rejected_max() -> usize {
    25
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecommenderConfig {
    pub real_start: RealStartConfig,
    pub completion: CompletionConfig,
    pub seeds: SeedsConfig,
    pub candidates: CandidatesConfig,
    pub scoring: ScoringConfig,
    pub availability: AvailabilityConfig,
    pub filters: FiltersConfig,
    pub rows: RowsConfig,
    pub continue_watching: ContinueWatchingConfig,
    pub hero: HeroConfig,
    pub logging: LoggingConfig,
    #[serde(default = "default_shelves_config")]
    pub shelves: ShelvesConfig,
    #[serde(default = "default_asking_config")]
    pub asking: AskingConfig,
    #[serde(default = "default_chart_config")]
    pub chart: ChartConfig,
}

impl Default for RecommenderConfig {
    fn default() -> Self {
        let mut base = Self::zeroed();
        if let Ok(entries) = parse_toml(DEFAULT_TOML) {
            for entry in entries {
                drop(base.apply_entry(&entry));
            }
        }
        base
    }
}

impl RecommenderConfig {
    /// Parses the built-in `recommender.toml` and validates it.
    pub fn from_builtin() -> Result<Self, String> {
        let mut cfg = Self::zeroed();
        cfg.apply_toml(DEFAULT_TOML)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Starts from the built-in default and overlays any keys present in `toml_text`.
    /// Unknown names or impossible values fail with a clear message.
    pub fn from_toml_overlay(toml_text: &str) -> Result<Self, String> {
        let mut cfg = Self::from_builtin()?;
        cfg.apply_toml(toml_text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn zeroed() -> Self {
        Self {
            real_start: RealStartConfig {
                min_minutes: 0,
                min_fraction: 0.0,
            },
            completion: CompletionConfig {
                episode_completed_fraction: 0.0,
                movie_finished_fraction: 0.0,
                short_movie_max_minutes: 0,
                short_movie_finished_fraction: 0.0,
            },
            seeds: SeedsConfig {
                movie_abandon_days: 0,
                movie_low_progress_max: 0.0,
                movie_mid_progress_max: 0.0,
                movie_high_progress_max: 0.0,
                movie_weight_low_active: 0.0,
                movie_weight_low_abandoned: 0.0,
                movie_weight_mid_active: 0.0,
                movie_weight_mid_abandoned: 0.0,
                movie_weight_high_active: 0.0,
                movie_weight_high_abandoned: 0.0,
                movie_weight_full: 0.0,
                movie_rewatch_multiplier: 0.0,
                movie_rewatch_cap: 0.0,
                series_episodes_band1_min: 0,
                series_episodes_band2_min: 0,
                series_episodes_band3_min: 0,
                series_episodes_band4_min: 0,
                series_weight_pilot: 0.0,
                series_weight_band1: 0.0,
                series_weight_band2: 0.0,
                series_weight_band3: 0.0,
                series_weight_band4: 0.0,
                series_weight_second_season: 0.0,
                series_binge_min_episodes: 0,
                series_binge_min_days: 0,
                series_binge_window_days: 0,
                series_binge_multiplier: 0.0,
                series_binge_cap: 0.0,
                series_abandon_days: 0,
                series_abandon_max_episodes: 0,
                recency_half_life_days: 0.0,
                recency_floor_weight: 0.0,
                recency_floor_series_min_table_weight: 0.0,
                saved_seed_weight: 0.0,
                saved_seed_decay_days: 0.0,
                min_weight: 0.0,
                max_seeds: 0,
            },
            candidates: CandidatesConfig {
                seed_page2_min_weight: 0.0,
                similar_fallback_threshold: 0,
                similar_fallback_multiplier: 0.0,
                collection_next_min_seed_weight: 0.0,
                details_fetch_limit: 0,
                details_fetch_pool_reserve_max: 0,
                tmdb_cache_min_days: 0,
                tmdb_cache_max_days: 0,
                tmdb_max_requests_per_second: 0,
                discover_filler_top_genres: 0,
                discover_filler_min_votes: 0,
            },
            scoring: ScoringConfig {
                weight_support: 0.0,
                weight_quality: 0.0,
                weight_freshness: 0.0,
                weight_popularity: 0.0,
                rank_band1_max: 0,
                rank_band2_max: 0,
                rank_band3_max: 0,
                rank_band4_max: 0,
                rank_factor_1_to_5: 0.0,
                rank_factor_6_to_10: 0.0,
                rank_factor_11_to_20: 0.0,
                rank_factor_21_to_40: 0.0,
                overlap_bonus_per_extra_seed: 0.0,
                overlap_bonus_cap: 0.0,
                support_saturation_k: 0.0,
                quality_m_movie: 0.0,
                quality_m_series: 0.0,
                quality_default_c: 0.0,
                quality_wr_min: 0.0,
                quality_wr_span: 0.0,
                freshness_recent_months: 0,
                freshness_mid_months: 0,
                freshness_recent_score: 0.0,
                freshness_mid_score: 0.0,
                jitter_amplitude: 0.0,
            },
            availability: AvailabilityConfig {
                cinema_only: CinemaOnly::Hide,
                home_release_fallback_months: 0,
                theatrical_window_days: 0,
                theatrical_window_multiplier: 0.0,
                no_country_provider_multiplier: 0.0,
                failed_play_one_hide_days: 0,
                failed_play_one_after_multiplier: 0.0,
                failed_play_two_hide_days: 0,
            },
            filters: FiltersConfig {
                min_vote_count_movie: 0,
                min_vote_count_series: 0,
            },
            rows: RowsConfig {
                max_per_collection_per_row: 0,
                max_per_collection_per_page: 0,
                max_per_director_in_first_slots: 0,
                director_cap_slots: 0,
                max_seed_share: 0.0,
                seed_share_cap_min_active_seeds: 0,
                row_gate_min_titles: 0,
                row_gate_min_score: 0.0,
                few_seeds_max: 0,
                few_seeds_personal_share: 0.0,
                for_you_size: 0,
                because_max_rows: 0,
                because_second_row_min_seeds: 0,
                because_third_row_min_seeds: 0,
                max_rows_after_continue: 0,
                because_min_seed_weight: 0.0,
                because_max_age_days: 0,
                because_size: 0,
                film_tonight_size: 0,
                film_tonight_max_minutes: 0,
                film_tonight_min_wr: 0.0,
                series_to_start_size: 0,
                short_series_max_seasons: 0,
                short_series_boost: 0.0,
                popular_size: 0,
                picks_size: 0,
                cold_start_hero_min_wr: 0.0,
            },
            continue_watching: ContinueWatchingConfig {
                max_items: 0,
                movie_idle_days: 0,
                series_idle_days: 0,
                order_weight_recency: 0.0,
                order_recency_half_life_days: 0.0,
                order_weight_sweet_spot: 0.0,
                order_sweet_spot_min: 0.0,
                order_sweet_spot_max: 0.0,
                order_sweet_spot_other: 0.0,
                order_weight_binge: 0.0,
                order_binge_min_days: 0,
                order_binge_window_days: 0,
            },
            hero: HeroConfig {
                continue_max_days: 0,
                continue_min_progress: 0.0,
                pick_min_wr: 0.0,
                repeat_cooldown_days: 0,
            },
            logging: LoggingConfig {
                shown_retention_days: 0,
                failed_play_retention_days: 0,
                why_rejected_max: 0,
            },
            shelves: ShelvesConfig {
                size: 0,
                discover_pages: 0,
                details_per_shelf: 0,
                weight_quality: 0.0,
                weight_popularity: 0.0,
                weight_support: 0.0,
                jitter_amplitude: 0.0,
                liked_genre_count: 0,
                untried_genre_count: 0,
                untried_genre_rotate_days: 0,
                new_movie_days: 0,
                new_movie_min_votes: 0,
                new_series_days: 0,
                new_series_min_votes: 0,
                genre_movie_min_votes: 0,
                genre_movie_min_average: 0.0,
                genre_series_min_votes: 0,
                genre_series_min_average: 0.0,
                genre_niche_series_min_votes: 0,
                country_movie_min_votes: 0,
                country_series_min_votes: 0,
                short_films_min_minutes: 0,
                short_films_max_minutes: 0,
                short_films_min_votes: 0,
                short_films_min_average: 0.0,
                short_series_min_votes: 0,
                true_story_movie_min_votes: 0,
                true_story_movie_min_average: 0.0,
                true_story_series_min_votes: 0,
                classics_min_age_years: 0,
                classics_min_votes: 0,
                classics_min_average: 0.0,
            },
            asking: AskingConfig {
                size: 0,
                min_titles: 0,
                early_max_seeds: 0,
                max_known_titles: 0,
                country_count: 0,
                discover_pages: 0,
                country_discover_pages: 0,
                details_limit: 0,
                max_per_main_genre: 0,
                max_per_decade: 0,
                max_per_collection: 0,
                max_per_director: 0,
                title_shown_max_days: 0,
                title_cooldown_days: 0,
                row_shown_max_days: 0,
                row_cooldown_days: 0,
            },
            chart: ChartConfig {
                min_titles: 0,
                week_badge_limit: 0,
                refresh_after_days: 0,
                recent_years: 0,
            },
        }
    }

    fn apply_toml(&mut self, text: &str) -> Result<(), String> {
        let entries = parse_toml(text)?;
        for entry in &entries {
            self.apply_entry(entry)?;
        }
        Ok(())
    }

    fn apply_entry(&mut self, entry: &TomlEntry) -> Result<(), String> {
        let sec = entry.section.as_str();
        let key = entry.key.as_str();
        let line = entry.line;
        let full = if sec.is_empty() {
            key.to_owned()
        } else {
            format!("{sec}.{key}")
        };
        match (sec, key) {
            ("real_start", "min_minutes") => {
                self.real_start.min_minutes = as_u32(entry, &full)?;
            }
            ("real_start", "min_fraction") => {
                self.real_start.min_fraction = as_f64(entry, &full)?;
            }

            ("completion", "episode_completed_fraction") => {
                self.completion.episode_completed_fraction = as_f64(entry, &full)?;
            }
            ("completion", "movie_finished_fraction") => {
                self.completion.movie_finished_fraction = as_f64(entry, &full)?;
            }
            ("completion", "short_movie_max_minutes") => {
                self.completion.short_movie_max_minutes = as_u32(entry, &full)?;
            }
            ("completion", "short_movie_finished_fraction") => {
                self.completion.short_movie_finished_fraction = as_f64(entry, &full)?;
            }

            ("seeds", "movie_abandon_days") => {
                self.seeds.movie_abandon_days = as_u32(entry, &full)?;
            }
            ("seeds", "movie_low_progress_max") => {
                self.seeds.movie_low_progress_max = as_f64(entry, &full)?;
            }
            ("seeds", "movie_mid_progress_max") => {
                self.seeds.movie_mid_progress_max = as_f64(entry, &full)?;
            }
            ("seeds", "movie_high_progress_max") => {
                self.seeds.movie_high_progress_max = as_f64(entry, &full)?;
            }
            ("seeds", "movie_weight_low_active") => {
                self.seeds.movie_weight_low_active = as_f64(entry, &full)?;
            }
            ("seeds", "movie_weight_low_abandoned") => {
                self.seeds.movie_weight_low_abandoned = as_f64(entry, &full)?;
            }
            ("seeds", "movie_weight_mid_active") => {
                self.seeds.movie_weight_mid_active = as_f64(entry, &full)?;
            }
            ("seeds", "movie_weight_mid_abandoned") => {
                self.seeds.movie_weight_mid_abandoned = as_f64(entry, &full)?;
            }
            ("seeds", "movie_weight_high_active") => {
                self.seeds.movie_weight_high_active = as_f64(entry, &full)?;
            }
            ("seeds", "movie_weight_high_abandoned") => {
                self.seeds.movie_weight_high_abandoned = as_f64(entry, &full)?;
            }
            ("seeds", "movie_weight_full") => {
                self.seeds.movie_weight_full = as_f64(entry, &full)?;
            }
            ("seeds", "movie_rewatch_multiplier") => {
                self.seeds.movie_rewatch_multiplier = as_f64(entry, &full)?;
            }
            ("seeds", "movie_rewatch_cap") => {
                self.seeds.movie_rewatch_cap = as_f64(entry, &full)?;
            }
            ("seeds", "series_episodes_band1_min") => {
                self.seeds.series_episodes_band1_min = as_u32(entry, &full)?;
            }
            ("seeds", "series_episodes_band2_min") => {
                self.seeds.series_episodes_band2_min = as_u32(entry, &full)?;
            }
            ("seeds", "series_episodes_band3_min") => {
                self.seeds.series_episodes_band3_min = as_u32(entry, &full)?;
            }
            ("seeds", "series_episodes_band4_min") => {
                self.seeds.series_episodes_band4_min = as_u32(entry, &full)?;
            }
            ("seeds", "series_weight_pilot") => {
                self.seeds.series_weight_pilot = as_f64(entry, &full)?;
            }
            ("seeds", "series_weight_band1") => {
                self.seeds.series_weight_band1 = as_f64(entry, &full)?;
            }
            ("seeds", "series_weight_band2") => {
                self.seeds.series_weight_band2 = as_f64(entry, &full)?;
            }
            ("seeds", "series_weight_band3") => {
                self.seeds.series_weight_band3 = as_f64(entry, &full)?;
            }
            ("seeds", "series_weight_band4") => {
                self.seeds.series_weight_band4 = as_f64(entry, &full)?;
            }
            ("seeds", "series_weight_second_season") => {
                self.seeds.series_weight_second_season = as_f64(entry, &full)?;
            }
            ("seeds", "series_binge_min_episodes") => {
                self.seeds.series_binge_min_episodes = as_u32(entry, &full)?;
            }
            ("seeds", "series_binge_min_days") => {
                self.seeds.series_binge_min_days = as_u32(entry, &full)?;
            }
            ("seeds", "series_binge_window_days") => {
                self.seeds.series_binge_window_days = as_u32(entry, &full)?;
            }
            ("seeds", "series_binge_multiplier") => {
                self.seeds.series_binge_multiplier = as_f64(entry, &full)?;
            }
            ("seeds", "series_binge_cap") => {
                self.seeds.series_binge_cap = as_f64(entry, &full)?;
            }
            ("seeds", "series_abandon_days") => {
                self.seeds.series_abandon_days = as_u32(entry, &full)?;
            }
            ("seeds", "series_abandon_max_episodes") => {
                self.seeds.series_abandon_max_episodes = as_u32(entry, &full)?;
            }
            ("seeds", "recency_half_life_days") => {
                self.seeds.recency_half_life_days = as_f64(entry, &full)?;
            }
            ("seeds", "recency_floor_weight") => {
                self.seeds.recency_floor_weight = as_f64(entry, &full)?;
            }
            ("seeds", "recency_floor_series_min_table_weight") => {
                self.seeds.recency_floor_series_min_table_weight = as_f64(entry, &full)?;
            }
            ("seeds", "saved_seed_weight") => {
                self.seeds.saved_seed_weight = as_f64(entry, &full)?;
            }
            ("seeds", "saved_seed_decay_days") => {
                self.seeds.saved_seed_decay_days = as_f64(entry, &full)?;
            }
            ("seeds", "min_weight") => {
                self.seeds.min_weight = as_f64(entry, &full)?;
            }
            ("seeds", "max_seeds") => {
                self.seeds.max_seeds = as_usize(entry, &full)?;
            }

            ("candidates", "seed_page2_min_weight") => {
                self.candidates.seed_page2_min_weight = as_f64(entry, &full)?;
            }
            ("candidates", "similar_fallback_threshold") => {
                self.candidates.similar_fallback_threshold = as_usize(entry, &full)?;
            }
            ("candidates", "similar_fallback_multiplier") => {
                self.candidates.similar_fallback_multiplier = as_f64(entry, &full)?;
            }
            ("candidates", "collection_next_min_seed_weight") => {
                self.candidates.collection_next_min_seed_weight = as_f64(entry, &full)?;
            }
            ("candidates", "details_fetch_limit") => {
                self.candidates.details_fetch_limit = as_usize(entry, &full)?;
            }
            ("candidates", "details_fetch_pool_reserve_max") => {
                self.candidates.details_fetch_pool_reserve_max = as_usize(entry, &full)?;
            }
            ("candidates", "tmdb_cache_min_days") => {
                self.candidates.tmdb_cache_min_days = as_u32(entry, &full)?;
            }
            ("candidates", "tmdb_cache_max_days") => {
                self.candidates.tmdb_cache_max_days = as_u32(entry, &full)?;
            }
            ("candidates", "tmdb_max_requests_per_second") => {
                self.candidates.tmdb_max_requests_per_second = as_u32(entry, &full)?;
            }
            ("candidates", "discover_filler_top_genres") => {
                self.candidates.discover_filler_top_genres = as_usize(entry, &full)?;
            }
            ("candidates", "discover_filler_min_votes") => {
                self.candidates.discover_filler_min_votes = as_u32(entry, &full)?;
            }

            ("scoring", "weight_support") => {
                self.scoring.weight_support = as_f64(entry, &full)?;
            }
            ("scoring", "weight_quality") => {
                self.scoring.weight_quality = as_f64(entry, &full)?;
            }
            ("scoring", "weight_freshness") => {
                self.scoring.weight_freshness = as_f64(entry, &full)?;
            }
            ("scoring", "weight_popularity") => {
                self.scoring.weight_popularity = as_f64(entry, &full)?;
            }
            ("scoring", "rank_band1_max") => {
                self.scoring.rank_band1_max = as_usize(entry, &full)?;
            }
            ("scoring", "rank_band2_max") => {
                self.scoring.rank_band2_max = as_usize(entry, &full)?;
            }
            ("scoring", "rank_band3_max") => {
                self.scoring.rank_band3_max = as_usize(entry, &full)?;
            }
            ("scoring", "rank_band4_max") => {
                self.scoring.rank_band4_max = as_usize(entry, &full)?;
            }
            ("scoring", "rank_factor_1_to_5") => {
                self.scoring.rank_factor_1_to_5 = as_f64(entry, &full)?;
            }
            ("scoring", "rank_factor_6_to_10") => {
                self.scoring.rank_factor_6_to_10 = as_f64(entry, &full)?;
            }
            ("scoring", "rank_factor_11_to_20") => {
                self.scoring.rank_factor_11_to_20 = as_f64(entry, &full)?;
            }
            ("scoring", "rank_factor_21_to_40") => {
                self.scoring.rank_factor_21_to_40 = as_f64(entry, &full)?;
            }
            ("scoring", "overlap_bonus_per_extra_seed") => {
                self.scoring.overlap_bonus_per_extra_seed = as_f64(entry, &full)?;
            }
            ("scoring", "overlap_bonus_cap") => {
                self.scoring.overlap_bonus_cap = as_f64(entry, &full)?;
            }
            ("scoring", "support_saturation_k") => {
                self.scoring.support_saturation_k = as_f64(entry, &full)?;
            }
            ("scoring", "quality_m_movie") => {
                self.scoring.quality_m_movie = as_f64(entry, &full)?;
            }
            ("scoring", "quality_m_series") => {
                self.scoring.quality_m_series = as_f64(entry, &full)?;
            }
            ("scoring", "quality_default_c") => {
                self.scoring.quality_default_c = as_f64(entry, &full)?;
            }
            ("scoring", "quality_wr_min") => {
                self.scoring.quality_wr_min = as_f64(entry, &full)?;
            }
            ("scoring", "quality_wr_span") => {
                self.scoring.quality_wr_span = as_f64(entry, &full)?;
            }
            ("scoring", "freshness_recent_months") => {
                self.scoring.freshness_recent_months = as_u32(entry, &full)?;
            }
            ("scoring", "freshness_mid_months") => {
                self.scoring.freshness_mid_months = as_u32(entry, &full)?;
            }
            ("scoring", "freshness_recent_score") => {
                self.scoring.freshness_recent_score = as_f64(entry, &full)?;
            }
            ("scoring", "freshness_mid_score") => {
                self.scoring.freshness_mid_score = as_f64(entry, &full)?;
            }
            ("scoring", "jitter_amplitude") => {
                self.scoring.jitter_amplitude = as_f64(entry, &full)?;
            }

            ("availability", "cinema_only") => {
                self.availability.cinema_only = match &entry.value {
                    TomlValue::String(word) if word == "hide" => CinemaOnly::Hide,
                    TomlValue::Float(val) => CinemaOnly::Multiplier(*val),
                    TomlValue::Int(val) => CinemaOnly::Multiplier(*val as f64),
                    _ => {
                        return Err(format!(
                            "line {line}: '{full}' must be \"hide\" or a multiplier in (0, 1]"
                        ));
                    }
                };
            }
            ("availability", "home_release_fallback_months") => {
                self.availability.home_release_fallback_months = as_u32(entry, &full)?;
            }
            ("availability", "theatrical_window_days") => {
                self.availability.theatrical_window_days = as_u32(entry, &full)?;
            }
            ("availability", "theatrical_window_multiplier") => {
                self.availability.theatrical_window_multiplier = as_f64(entry, &full)?;
            }
            ("availability", "no_country_provider_multiplier") => {
                self.availability.no_country_provider_multiplier = as_f64(entry, &full)?;
            }
            ("availability", "failed_play_one_hide_days") => {
                self.availability.failed_play_one_hide_days = as_u32(entry, &full)?;
            }
            ("availability", "failed_play_one_after_multiplier") => {
                self.availability.failed_play_one_after_multiplier = as_f64(entry, &full)?;
            }
            ("availability", "failed_play_two_hide_days") => {
                self.availability.failed_play_two_hide_days = as_u32(entry, &full)?;
            }

            ("filters", "min_vote_count_movie") => {
                self.filters.min_vote_count_movie = as_u32(entry, &full)?;
            }
            ("filters", "min_vote_count_series") => {
                self.filters.min_vote_count_series = as_u32(entry, &full)?;
            }

            ("rows", "max_per_collection_per_row") => {
                self.rows.max_per_collection_per_row = as_usize(entry, &full)?;
            }
            ("rows", "max_per_collection_per_page") => {
                self.rows.max_per_collection_per_page = as_usize(entry, &full)?;
            }
            ("rows", "max_per_director_in_first_slots") => {
                self.rows.max_per_director_in_first_slots = as_usize(entry, &full)?;
            }
            ("rows", "director_cap_slots") => {
                self.rows.director_cap_slots = as_usize(entry, &full)?;
            }
            ("rows", "max_seed_share") => {
                self.rows.max_seed_share = as_f64(entry, &full)?;
            }
            ("rows", "seed_share_cap_min_active_seeds") => {
                self.rows.seed_share_cap_min_active_seeds = as_usize(entry, &full)?;
            }
            ("rows", "row_gate_min_titles") => {
                self.rows.row_gate_min_titles = as_usize(entry, &full)?;
            }
            ("rows", "row_gate_min_score") => {
                self.rows.row_gate_min_score = as_f64(entry, &full)?;
            }
            ("rows", "few_seeds_max") => {
                self.rows.few_seeds_max = as_usize(entry, &full)?;
            }
            ("rows", "few_seeds_personal_share") => {
                self.rows.few_seeds_personal_share = as_f64(entry, &full)?;
            }
            ("rows", "for_you_size") => {
                self.rows.for_you_size = as_usize(entry, &full)?;
            }
            ("rows", "because_max_rows") => {
                self.rows.because_max_rows = as_usize(entry, &full)?;
            }
            ("rows", "because_second_row_min_seeds") => {
                self.rows.because_second_row_min_seeds = as_usize(entry, &full)?;
            }
            ("rows", "because_third_row_min_seeds") => {
                self.rows.because_third_row_min_seeds = as_usize(entry, &full)?;
            }
            ("rows", "max_rows_after_continue") => {
                self.rows.max_rows_after_continue = as_usize(entry, &full)?;
            }
            ("rows", "because_min_seed_weight") => {
                self.rows.because_min_seed_weight = as_f64(entry, &full)?;
            }
            ("rows", "because_max_age_days") => {
                self.rows.because_max_age_days = as_u32(entry, &full)?;
            }
            ("rows", "because_size") => {
                self.rows.because_size = as_usize(entry, &full)?;
            }
            ("rows", "film_tonight_size") => {
                self.rows.film_tonight_size = as_usize(entry, &full)?;
            }
            ("rows", "film_tonight_max_minutes") => {
                self.rows.film_tonight_max_minutes = as_u32(entry, &full)?;
            }
            ("rows", "film_tonight_min_wr") => {
                self.rows.film_tonight_min_wr = as_f64(entry, &full)?;
            }
            ("rows", "series_to_start_size") => {
                self.rows.series_to_start_size = as_usize(entry, &full)?;
            }
            ("rows", "short_series_max_seasons") => {
                self.rows.short_series_max_seasons = as_usize(entry, &full)?;
            }
            ("rows", "short_series_boost") => {
                self.rows.short_series_boost = as_f64(entry, &full)?;
            }
            ("rows", "popular_size") => {
                self.rows.popular_size = as_usize(entry, &full)?;
            }
            ("rows", "picks_size") => {
                self.rows.picks_size = as_usize(entry, &full)?;
            }
            ("rows", "cold_start_hero_min_wr") => {
                self.rows.cold_start_hero_min_wr = as_f64(entry, &full)?;
            }

            ("continue_watching", "max_items") => {
                self.continue_watching.max_items = as_usize(entry, &full)?;
            }
            ("continue_watching", "movie_idle_days") => {
                self.continue_watching.movie_idle_days = as_u32(entry, &full)?;
            }
            ("continue_watching", "series_idle_days") => {
                self.continue_watching.series_idle_days = as_u32(entry, &full)?;
            }
            ("continue_watching", "order_weight_recency") => {
                self.continue_watching.order_weight_recency = as_f64(entry, &full)?;
            }
            ("continue_watching", "order_recency_half_life_days") => {
                self.continue_watching.order_recency_half_life_days = as_f64(entry, &full)?;
            }
            ("continue_watching", "order_weight_sweet_spot") => {
                self.continue_watching.order_weight_sweet_spot = as_f64(entry, &full)?;
            }
            ("continue_watching", "order_sweet_spot_min") => {
                self.continue_watching.order_sweet_spot_min = as_f64(entry, &full)?;
            }
            ("continue_watching", "order_sweet_spot_max") => {
                self.continue_watching.order_sweet_spot_max = as_f64(entry, &full)?;
            }
            ("continue_watching", "order_sweet_spot_other") => {
                self.continue_watching.order_sweet_spot_other = as_f64(entry, &full)?;
            }
            ("continue_watching", "order_weight_binge") => {
                self.continue_watching.order_weight_binge = as_f64(entry, &full)?;
            }
            ("continue_watching", "order_binge_min_days") => {
                self.continue_watching.order_binge_min_days = as_u32(entry, &full)?;
            }
            ("continue_watching", "order_binge_window_days") => {
                self.continue_watching.order_binge_window_days = as_u32(entry, &full)?;
            }

            ("hero", "continue_max_days") => {
                self.hero.continue_max_days = as_u32(entry, &full)?;
            }
            ("hero", "continue_min_progress") => {
                self.hero.continue_min_progress = as_f64(entry, &full)?;
            }
            ("hero", "pick_min_wr") => {
                self.hero.pick_min_wr = as_f64(entry, &full)?;
            }
            ("hero", "repeat_cooldown_days") => {
                self.hero.repeat_cooldown_days = as_u32(entry, &full)?;
            }

            ("logging", "shown_retention_days") => {
                self.logging.shown_retention_days = as_u32(entry, &full)?;
            }
            ("logging", "failed_play_retention_days") => {
                self.logging.failed_play_retention_days = as_u32(entry, &full)?;
            }
            ("logging", "why_rejected_max") => {
                self.logging.why_rejected_max = as_usize(entry, &full)?;
            }

            ("shelves", "size") => {
                self.shelves.size = as_usize(entry, &full)?;
            }
            ("shelves", "discover_pages") => {
                self.shelves.discover_pages = as_u32(entry, &full)?;
            }
            ("shelves", "details_per_shelf") => {
                self.shelves.details_per_shelf = as_usize(entry, &full)?;
            }
            ("shelves", "weight_quality") => {
                self.shelves.weight_quality = as_f64(entry, &full)?;
            }
            ("shelves", "weight_popularity") => {
                self.shelves.weight_popularity = as_f64(entry, &full)?;
            }
            ("shelves", "weight_support") => {
                self.shelves.weight_support = as_f64(entry, &full)?;
            }
            ("shelves", "jitter_amplitude") => {
                self.shelves.jitter_amplitude = as_f64(entry, &full)?;
            }
            ("shelves", "liked_genre_count") => {
                self.shelves.liked_genre_count = as_usize(entry, &full)?;
            }
            ("shelves", "untried_genre_count") => {
                self.shelves.untried_genre_count = as_usize(entry, &full)?;
            }
            ("shelves", "untried_genre_rotate_days") => {
                self.shelves.untried_genre_rotate_days = as_u32(entry, &full)?;
            }
            ("shelves", "new_movie_days") => {
                self.shelves.new_movie_days = as_u32(entry, &full)?;
            }
            ("shelves", "new_movie_min_votes") => {
                self.shelves.new_movie_min_votes = as_u32(entry, &full)?;
            }
            ("shelves", "new_series_days") => {
                self.shelves.new_series_days = as_u32(entry, &full)?;
            }
            ("shelves", "new_series_min_votes") => {
                self.shelves.new_series_min_votes = as_u32(entry, &full)?;
            }
            ("shelves", "genre_movie_min_votes") => {
                self.shelves.genre_movie_min_votes = as_u32(entry, &full)?;
            }
            ("shelves", "genre_movie_min_average") => {
                self.shelves.genre_movie_min_average = as_f64(entry, &full)?;
            }
            ("shelves", "genre_series_min_votes") => {
                self.shelves.genre_series_min_votes = as_u32(entry, &full)?;
            }
            ("shelves", "genre_series_min_average") => {
                self.shelves.genre_series_min_average = as_f64(entry, &full)?;
            }
            ("shelves", "genre_niche_series_min_votes") => {
                self.shelves.genre_niche_series_min_votes = as_u32(entry, &full)?;
            }
            ("shelves", "country_movie_min_votes") => {
                self.shelves.country_movie_min_votes = as_u32(entry, &full)?;
            }
            ("shelves", "country_series_min_votes") => {
                self.shelves.country_series_min_votes = as_u32(entry, &full)?;
            }
            ("shelves", "short_films_min_minutes") => {
                self.shelves.short_films_min_minutes = as_u32(entry, &full)?;
            }
            ("shelves", "short_films_max_minutes") => {
                self.shelves.short_films_max_minutes = as_u32(entry, &full)?;
            }
            ("shelves", "short_films_min_votes") => {
                self.shelves.short_films_min_votes = as_u32(entry, &full)?;
            }
            ("shelves", "short_films_min_average") => {
                self.shelves.short_films_min_average = as_f64(entry, &full)?;
            }
            ("shelves", "short_series_min_votes") => {
                self.shelves.short_series_min_votes = as_u32(entry, &full)?;
            }
            ("shelves", "true_story_movie_min_votes") => {
                self.shelves.true_story_movie_min_votes = as_u32(entry, &full)?;
            }
            ("shelves", "true_story_movie_min_average") => {
                self.shelves.true_story_movie_min_average = as_f64(entry, &full)?;
            }
            ("shelves", "true_story_series_min_votes") => {
                self.shelves.true_story_series_min_votes = as_u32(entry, &full)?;
            }
            ("shelves", "classics_min_age_years") => {
                self.shelves.classics_min_age_years = as_u32(entry, &full)?;
            }
            ("shelves", "classics_min_votes") => {
                self.shelves.classics_min_votes = as_u32(entry, &full)?;
            }
            ("shelves", "classics_min_average") => {
                self.shelves.classics_min_average = as_f64(entry, &full)?;
            }

            ("asking", "size") => {
                self.asking.size = as_usize(entry, &full)?;
            }
            ("asking", "min_titles") => {
                self.asking.min_titles = as_usize(entry, &full)?;
            }
            ("asking", "early_max_seeds") => {
                self.asking.early_max_seeds = as_usize(entry, &full)?;
            }
            ("asking", "max_known_titles") => {
                self.asking.max_known_titles = as_usize(entry, &full)?;
            }
            ("asking", "country_count") => {
                self.asking.country_count = as_usize(entry, &full)?;
            }
            ("asking", "discover_pages") => {
                self.asking.discover_pages = as_u32(entry, &full)?;
            }
            ("asking", "country_discover_pages") => {
                self.asking.country_discover_pages = as_u32(entry, &full)?;
            }
            ("asking", "details_limit") => {
                self.asking.details_limit = as_usize(entry, &full)?;
            }
            ("asking", "max_per_main_genre") => {
                self.asking.max_per_main_genre = as_usize(entry, &full)?;
            }
            ("asking", "max_per_decade") => {
                self.asking.max_per_decade = as_usize(entry, &full)?;
            }
            ("asking", "max_per_collection") => {
                self.asking.max_per_collection = as_usize(entry, &full)?;
            }
            ("asking", "max_per_director") => {
                self.asking.max_per_director = as_usize(entry, &full)?;
            }
            ("asking", "title_shown_max_days") => {
                self.asking.title_shown_max_days = as_usize(entry, &full)?;
            }
            ("asking", "title_cooldown_days") => {
                self.asking.title_cooldown_days = as_u32(entry, &full)?;
            }
            ("asking", "row_shown_max_days") => {
                self.asking.row_shown_max_days = as_usize(entry, &full)?;
            }
            ("asking", "row_cooldown_days") => {
                self.asking.row_cooldown_days = as_u32(entry, &full)?;
            }

            ("chart", "min_titles") => {
                self.chart.min_titles = as_usize(entry, &full)?;
            }
            ("chart", "week_badge_limit") => {
                self.chart.week_badge_limit = as_usize(entry, &full)?;
            }
            ("chart", "refresh_after_days") => {
                self.chart.refresh_after_days = as_u32(entry, &full)?;
            }
            ("chart", "recent_years") => {
                self.chart.recent_years = as_u32(entry, &full)?;
            }

            _ => return Err(format!("line {line}: unknown recommender setting '{full}'")),
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        check_u32_pos(self.real_start.min_minutes, "real_start.min_minutes")?;
        check_unit_open(self.real_start.min_fraction, "real_start.min_fraction")?;

        check_unit_open(
            self.completion.episode_completed_fraction,
            "completion.episode_completed_fraction",
        )?;
        check_unit_open(
            self.completion.movie_finished_fraction,
            "completion.movie_finished_fraction",
        )?;
        check_u32_pos(
            self.completion.short_movie_max_minutes,
            "completion.short_movie_max_minutes",
        )?;
        check_unit_open(
            self.completion.short_movie_finished_fraction,
            "completion.short_movie_finished_fraction",
        )?;

        let seeds = &self.seeds;
        check_unit_open(seeds.movie_low_progress_max, "seeds.movie_low_progress_max")?;
        check_unit_open(seeds.movie_mid_progress_max, "seeds.movie_mid_progress_max")?;
        check_unit_open(
            seeds.movie_high_progress_max,
            "seeds.movie_high_progress_max",
        )?;
        if !(seeds.movie_low_progress_max < seeds.movie_mid_progress_max
            && seeds.movie_mid_progress_max < seeds.movie_high_progress_max)
        {
            return Err("seeds movie progress thresholds must strictly increase".to_owned());
        }
        for (val, name) in [
            (
                seeds.movie_weight_low_active,
                "seeds.movie_weight_low_active",
            ),
            (
                seeds.movie_weight_low_abandoned,
                "seeds.movie_weight_low_abandoned",
            ),
            (
                seeds.movie_weight_mid_active,
                "seeds.movie_weight_mid_active",
            ),
            (
                seeds.movie_weight_mid_abandoned,
                "seeds.movie_weight_mid_abandoned",
            ),
            (
                seeds.movie_weight_high_active,
                "seeds.movie_weight_high_active",
            ),
            (
                seeds.movie_weight_high_abandoned,
                "seeds.movie_weight_high_abandoned",
            ),
            (seeds.movie_weight_full, "seeds.movie_weight_full"),
            (seeds.series_weight_pilot, "seeds.series_weight_pilot"),
            (seeds.series_weight_band1, "seeds.series_weight_band1"),
            (seeds.series_weight_band2, "seeds.series_weight_band2"),
            (seeds.series_weight_band3, "seeds.series_weight_band3"),
            (seeds.series_weight_band4, "seeds.series_weight_band4"),
            (
                seeds.series_weight_second_season,
                "seeds.series_weight_second_season",
            ),
            (seeds.recency_floor_weight, "seeds.recency_floor_weight"),
            (
                seeds.recency_floor_series_min_table_weight,
                "seeds.recency_floor_series_min_table_weight",
            ),
            (seeds.saved_seed_weight, "seeds.saved_seed_weight"),
            (seeds.min_weight, "seeds.min_weight"),
        ] {
            check_non_neg(val, name)?;
        }
        if seeds.movie_rewatch_multiplier < 1.0 || !seeds.movie_rewatch_multiplier.is_finite() {
            return Err("seeds.movie_rewatch_multiplier must be >= 1.0".to_owned());
        }
        if seeds.movie_rewatch_cap < seeds.movie_weight_full || !seeds.movie_rewatch_cap.is_finite()
        {
            return Err("seeds.movie_rewatch_cap must be >= seeds.movie_weight_full".to_owned());
        }
        if !(seeds.series_episodes_band1_min > 0
            && seeds.series_episodes_band1_min < seeds.series_episodes_band2_min
            && seeds.series_episodes_band2_min < seeds.series_episodes_band3_min
            && seeds.series_episodes_band3_min < seeds.series_episodes_band4_min)
        {
            return Err("seeds series episode bands must strictly increase above 0".to_owned());
        }
        if seeds.series_binge_min_episodes == 0
            || seeds.series_binge_min_days == 0
            || seeds.series_binge_window_days == 0
        {
            return Err("seeds series binge minimums and window must be > 0".to_owned());
        }
        if seeds.series_binge_multiplier < 1.0 || !seeds.series_binge_multiplier.is_finite() {
            return Err("seeds.series_binge_multiplier must be >= 1.0".to_owned());
        }
        if seeds.series_binge_cap < seeds.series_weight_second_season
            || !seeds.series_binge_cap.is_finite()
        {
            return Err(
                "seeds.series_binge_cap must be >= seeds.series_weight_second_season".to_owned(),
            );
        }
        check_pos(seeds.recency_half_life_days, "seeds.recency_half_life_days")?;
        check_pos(seeds.saved_seed_decay_days, "seeds.saved_seed_decay_days")?;
        check_usize_pos(seeds.max_seeds, "seeds.max_seeds")?;

        let cands = &self.candidates;
        check_non_neg(
            cands.seed_page2_min_weight,
            "candidates.seed_page2_min_weight",
        )?;
        check_unit(
            cands.similar_fallback_multiplier,
            "candidates.similar_fallback_multiplier",
        )?;
        check_non_neg(
            cands.collection_next_min_seed_weight,
            "candidates.collection_next_min_seed_weight",
        )?;
        check_usize_pos(cands.details_fetch_limit, "candidates.details_fetch_limit")?;
        if cands.details_fetch_pool_reserve_max > cands.details_fetch_limit {
            return Err(
                "candidates.details_fetch_pool_reserve_max must be <= details_fetch_limit"
                    .to_owned(),
            );
        }
        if cands.tmdb_cache_min_days == 0 || cands.tmdb_cache_min_days > cands.tmdb_cache_max_days {
            return Err(
                "candidates.tmdb_cache_min_days must be in 1..=tmdb_cache_max_days".to_owned(),
            );
        }
        if cands.tmdb_cache_max_days > 180 {
            return Err(
                "candidates.tmdb_cache_max_days must be <= 180 (TMDB 6-month limit)".to_owned(),
            );
        }
        check_u32_pos(
            cands.tmdb_max_requests_per_second,
            "candidates.tmdb_max_requests_per_second",
        )?;
        check_usize_pos(
            cands.discover_filler_top_genres,
            "candidates.discover_filler_top_genres",
        )?;
        check_u32_pos(
            cands.discover_filler_min_votes,
            "candidates.discover_filler_min_votes",
        )?;

        let scoring = &self.scoring;
        for (val, name) in [
            (scoring.weight_support, "scoring.weight_support"),
            (scoring.weight_quality, "scoring.weight_quality"),
            (scoring.weight_freshness, "scoring.weight_freshness"),
            (scoring.weight_popularity, "scoring.weight_popularity"),
        ] {
            check_non_neg(val, name)?;
        }
        if scoring.weight_support
            + scoring.weight_quality
            + scoring.weight_freshness
            + scoring.weight_popularity
            <= 0.0
        {
            return Err("scoring weights must sum to a positive number".to_owned());
        }
        if !(scoring.rank_band1_max > 0
            && scoring.rank_band1_max < scoring.rank_band2_max
            && scoring.rank_band2_max < scoring.rank_band3_max
            && scoring.rank_band3_max < scoring.rank_band4_max)
        {
            return Err("scoring rank bands must strictly increase above 0".to_owned());
        }
        for (val, name) in [
            (scoring.rank_factor_1_to_5, "scoring.rank_factor_1_to_5"),
            (scoring.rank_factor_6_to_10, "scoring.rank_factor_6_to_10"),
            (scoring.rank_factor_11_to_20, "scoring.rank_factor_11_to_20"),
            (scoring.rank_factor_21_to_40, "scoring.rank_factor_21_to_40"),
            (
                scoring.overlap_bonus_per_extra_seed,
                "scoring.overlap_bonus_per_extra_seed",
            ),
            (
                scoring.freshness_recent_score,
                "scoring.freshness_recent_score",
            ),
            (scoring.freshness_mid_score, "scoring.freshness_mid_score"),
        ] {
            check_non_neg(val, name)?;
        }
        if scoring.overlap_bonus_cap < 1.0 || !scoring.overlap_bonus_cap.is_finite() {
            return Err("scoring.overlap_bonus_cap must be >= 1.0".to_owned());
        }
        check_pos(scoring.support_saturation_k, "scoring.support_saturation_k")?;
        check_pos(scoring.quality_m_movie, "scoring.quality_m_movie")?;
        check_pos(scoring.quality_m_series, "scoring.quality_m_series")?;
        if !(0.0..=10.0).contains(&scoring.quality_default_c)
            || !scoring.quality_default_c.is_finite()
        {
            return Err("scoring.quality_default_c must be in 0.0..=10.0".to_owned());
        }
        if !(0.0..=10.0).contains(&scoring.quality_wr_min) || !scoring.quality_wr_min.is_finite() {
            return Err("scoring.quality_wr_min must be in 0.0..=10.0".to_owned());
        }
        check_pos(scoring.quality_wr_span, "scoring.quality_wr_span")?;
        if scoring.freshness_recent_months == 0
            || scoring.freshness_recent_months >= scoring.freshness_mid_months
        {
            return Err(
                "scoring.freshness_recent_months must be > 0 and < freshness_mid_months".to_owned(),
            );
        }
        if !(0.0..1.0).contains(&scoring.jitter_amplitude) || !scoring.jitter_amplitude.is_finite()
        {
            return Err("scoring.jitter_amplitude must be in [0.0, 1.0)".to_owned());
        }

        let avail = &self.availability;
        if let CinemaOnly::Multiplier(mult) = avail.cinema_only
            && !(0.0 < mult && mult <= 1.0 && mult.is_finite())
        {
            return Err("availability.cinema_only multiplier must be in (0.0, 1.0]".to_owned());
        }
        check_u32_pos(
            avail.home_release_fallback_months,
            "availability.home_release_fallback_months",
        )?;
        check_unit_open(
            avail.theatrical_window_multiplier,
            "availability.theatrical_window_multiplier",
        )?;
        check_unit_open(
            avail.no_country_provider_multiplier,
            "availability.no_country_provider_multiplier",
        )?;
        check_unit_open(
            avail.failed_play_one_after_multiplier,
            "availability.failed_play_one_after_multiplier",
        )?;

        let rows = &self.rows;
        check_usize_pos(
            rows.max_per_collection_per_row,
            "rows.max_per_collection_per_row",
        )?;
        if rows.max_per_collection_per_page < rows.max_per_collection_per_row {
            return Err(
                "rows.max_per_collection_per_page must be >= max_per_collection_per_row".to_owned(),
            );
        }
        check_usize_pos(
            rows.max_per_director_in_first_slots,
            "rows.max_per_director_in_first_slots",
        )?;
        check_usize_pos(rows.director_cap_slots, "rows.director_cap_slots")?;
        check_usize_pos(
            rows.because_second_row_min_seeds,
            "rows.because_second_row_min_seeds",
        )?;
        if rows.because_third_row_min_seeds < rows.because_second_row_min_seeds {
            return Err(
                "rows.because_third_row_min_seeds must be >= because_second_row_min_seeds"
                    .to_owned(),
            );
        }
        check_usize_pos(rows.max_rows_after_continue, "rows.max_rows_after_continue")?;
        check_unit_open(rows.max_seed_share, "rows.max_seed_share")?;
        check_usize_pos(
            rows.seed_share_cap_min_active_seeds,
            "rows.seed_share_cap_min_active_seeds",
        )?;
        check_usize_pos(rows.row_gate_min_titles, "rows.row_gate_min_titles")?;
        check_unit(rows.row_gate_min_score, "rows.row_gate_min_score")?;
        check_unit_open(
            rows.few_seeds_personal_share,
            "rows.few_seeds_personal_share",
        )?;
        check_usize_pos(rows.for_you_size, "rows.for_you_size")?;
        check_non_neg(rows.because_min_seed_weight, "rows.because_min_seed_weight")?;
        check_usize_pos(rows.because_size, "rows.because_size")?;
        check_usize_pos(rows.film_tonight_size, "rows.film_tonight_size")?;
        check_u32_pos(
            rows.film_tonight_max_minutes,
            "rows.film_tonight_max_minutes",
        )?;
        if !(0.0..=10.0).contains(&rows.film_tonight_min_wr)
            || !rows.film_tonight_min_wr.is_finite()
        {
            return Err("rows.film_tonight_min_wr must be in 0.0..=10.0".to_owned());
        }
        check_usize_pos(rows.series_to_start_size, "rows.series_to_start_size")?;
        check_usize_pos(
            rows.short_series_max_seasons,
            "rows.short_series_max_seasons",
        )?;
        if rows.short_series_boost < 1.0 || !rows.short_series_boost.is_finite() {
            return Err("rows.short_series_boost must be >= 1.0".to_owned());
        }
        check_usize_pos(rows.popular_size, "rows.popular_size")?;
        check_usize_pos(rows.picks_size, "rows.picks_size")?;
        if !(0.0..=10.0).contains(&rows.cold_start_hero_min_wr)
            || !rows.cold_start_hero_min_wr.is_finite()
        {
            return Err("rows.cold_start_hero_min_wr must be in 0.0..=10.0".to_owned());
        }

        let cont = &self.continue_watching;
        check_usize_pos(cont.max_items, "continue_watching.max_items")?;
        check_u32_pos(cont.movie_idle_days, "continue_watching.movie_idle_days")?;
        check_u32_pos(cont.series_idle_days, "continue_watching.series_idle_days")?;
        check_non_neg(
            cont.order_weight_recency,
            "continue_watching.order_weight_recency",
        )?;
        check_non_neg(
            cont.order_weight_sweet_spot,
            "continue_watching.order_weight_sweet_spot",
        )?;
        check_non_neg(
            cont.order_weight_binge,
            "continue_watching.order_weight_binge",
        )?;
        if cont.order_weight_recency + cont.order_weight_sweet_spot + cont.order_weight_binge <= 0.0
        {
            return Err("continue_watching order weights must sum to a positive number".to_owned());
        }
        check_pos(
            cont.order_recency_half_life_days,
            "continue_watching.order_recency_half_life_days",
        )?;
        check_unit(
            cont.order_sweet_spot_min,
            "continue_watching.order_sweet_spot_min",
        )?;
        check_unit(
            cont.order_sweet_spot_max,
            "continue_watching.order_sweet_spot_max",
        )?;
        if cont.order_sweet_spot_min >= cont.order_sweet_spot_max {
            return Err(
                "continue_watching.order_sweet_spot_min must be < order_sweet_spot_max".to_owned(),
            );
        }
        check_unit(
            cont.order_sweet_spot_other,
            "continue_watching.order_sweet_spot_other",
        )?;
        check_u32_pos(
            cont.order_binge_min_days,
            "continue_watching.order_binge_min_days",
        )?;
        check_u32_pos(
            cont.order_binge_window_days,
            "continue_watching.order_binge_window_days",
        )?;

        let hero = &self.hero;
        check_unit(hero.continue_min_progress, "hero.continue_min_progress")?;
        if !(0.0..=10.0).contains(&hero.pick_min_wr) || !hero.pick_min_wr.is_finite() {
            return Err("hero.pick_min_wr must be in 0.0..=10.0".to_owned());
        }

        check_u32_pos(
            self.logging.shown_retention_days,
            "logging.shown_retention_days",
        )?;
        check_u32_pos(
            self.logging.failed_play_retention_days,
            "logging.failed_play_retention_days",
        )?;
        check_usize_pos(self.logging.why_rejected_max, "logging.why_rejected_max")?;

        let shelves = &self.shelves;
        check_usize_pos(shelves.size, "shelves.size")?;
        check_u32_pos(shelves.discover_pages, "shelves.discover_pages")?;
        check_usize_pos(shelves.details_per_shelf, "shelves.details_per_shelf")?;
        for (val, name) in [
            (shelves.weight_quality, "shelves.weight_quality"),
            (shelves.weight_popularity, "shelves.weight_popularity"),
            (shelves.weight_support, "shelves.weight_support"),
        ] {
            check_non_neg(val, name)?;
        }
        let shelf_weight_sum =
            shelves.weight_quality + shelves.weight_popularity + shelves.weight_support;
        if (shelf_weight_sum - 1.0).abs() > 1e-6 {
            return Err(format!(
                "shelves weights must sum to 1.0 (got {shelf_weight_sum})"
            ));
        }
        if !(0.0..1.0).contains(&shelves.jitter_amplitude) || !shelves.jitter_amplitude.is_finite()
        {
            return Err("shelves.jitter_amplitude must be in [0.0, 1.0)".to_owned());
        }
        check_u32_pos(
            shelves.untried_genre_rotate_days,
            "shelves.untried_genre_rotate_days",
        )?;
        check_u32_pos(shelves.new_movie_days, "shelves.new_movie_days")?;
        check_u32_pos(shelves.new_series_days, "shelves.new_series_days")?;
        check_u32_pos(
            shelves.short_films_min_minutes,
            "shelves.short_films_min_minutes",
        )?;
        if shelves.short_films_max_minutes < shelves.short_films_min_minutes {
            return Err(
                "shelves.short_films_max_minutes must be >= short_films_min_minutes".to_owned(),
            );
        }
        check_u32_pos(
            shelves.classics_min_age_years,
            "shelves.classics_min_age_years",
        )?;
        for (val, name) in [
            (
                shelves.genre_movie_min_average,
                "shelves.genre_movie_min_average",
            ),
            (
                shelves.genre_series_min_average,
                "shelves.genre_series_min_average",
            ),
            (
                shelves.short_films_min_average,
                "shelves.short_films_min_average",
            ),
            (
                shelves.true_story_movie_min_average,
                "shelves.true_story_movie_min_average",
            ),
            (shelves.classics_min_average, "shelves.classics_min_average"),
        ] {
            if !(0.0..=10.0).contains(&val) || !val.is_finite() {
                return Err(format!("{name} must be in 0.0..=10.0"));
            }
        }

        let asking = &self.asking;
        check_usize_pos(asking.size, "asking.size")?;
        check_usize_pos(asking.min_titles, "asking.min_titles")?;
        if asking.min_titles > asking.size {
            return Err("asking.min_titles must be <= asking.size".to_owned());
        }
        check_usize_pos(asking.max_known_titles, "asking.max_known_titles")?;
        if asking.country_count > asking.size {
            return Err("asking.country_count must be <= asking.size".to_owned());
        }
        check_u32_pos(asking.discover_pages, "asking.discover_pages")?;
        check_u32_pos(
            asking.country_discover_pages,
            "asking.country_discover_pages",
        )?;
        check_usize_pos(asking.details_limit, "asking.details_limit")?;
        check_usize_pos(asking.max_per_main_genre, "asking.max_per_main_genre")?;
        check_usize_pos(asking.max_per_decade, "asking.max_per_decade")?;
        check_usize_pos(asking.max_per_collection, "asking.max_per_collection")?;
        check_usize_pos(asking.max_per_director, "asking.max_per_director")?;
        check_usize_pos(asking.title_shown_max_days, "asking.title_shown_max_days")?;
        check_u32_pos(asking.title_cooldown_days, "asking.title_cooldown_days")?;
        check_usize_pos(asking.row_shown_max_days, "asking.row_shown_max_days")?;
        check_u32_pos(asking.row_cooldown_days, "asking.row_cooldown_days")?;

        let chart = &self.chart;
        check_usize_pos(chart.min_titles, "chart.min_titles")?;
        check_usize_pos(chart.week_badge_limit, "chart.week_badge_limit")?;
        check_u32_pos(chart.refresh_after_days, "chart.refresh_after_days")?;
        check_u32_pos(chart.recent_years, "chart.recent_years")?;
        Ok(())
    }
}

fn as_f64(entry: &TomlEntry, full: &str) -> Result<f64, String> {
    match entry.value {
        TomlValue::Float(val) => Ok(val),
        TomlValue::Int(val) => Ok(val as f64),
        _ => Err(format!("line {}: '{full}' must be a number", entry.line)),
    }
}

fn as_u32(entry: &TomlEntry, full: &str) -> Result<u32, String> {
    match entry.value {
        TomlValue::Int(val) => u32::try_from(val).map_err(|_| {
            format!(
                "line {}: '{full}' must be a non-negative integer",
                entry.line
            )
        }),
        _ => Err(format!(
            "line {}: '{full}' must be a non-negative integer",
            entry.line
        )),
    }
}

fn as_usize(entry: &TomlEntry, full: &str) -> Result<usize, String> {
    match entry.value {
        TomlValue::Int(val) => usize::try_from(val).map_err(|_| {
            format!(
                "line {}: '{full}' must be a non-negative integer",
                entry.line
            )
        }),
        _ => Err(format!(
            "line {}: '{full}' must be a non-negative integer",
            entry.line
        )),
    }
}

fn check_non_neg(val: f64, name: &str) -> Result<(), String> {
    if !val.is_finite() || val < 0.0 {
        return Err(format!("{name} must be finite and >= 0.0"));
    }
    Ok(())
}

fn check_pos(val: f64, name: &str) -> Result<(), String> {
    if !val.is_finite() || val <= 0.0 {
        return Err(format!("{name} must be finite and > 0.0"));
    }
    Ok(())
}

fn check_unit(val: f64, name: &str) -> Result<(), String> {
    if !val.is_finite() || !(0.0..=1.0).contains(&val) {
        return Err(format!("{name} must be in 0.0..=1.0"));
    }
    Ok(())
}

fn check_unit_open(val: f64, name: &str) -> Result<(), String> {
    if !(val.is_finite() && 0.0 < val && val <= 1.0) {
        return Err(format!("{name} must be in (0.0, 1.0]"));
    }
    Ok(())
}

fn check_u32_pos(val: u32, name: &str) -> Result<(), String> {
    if val == 0 {
        return Err(format!("{name} must be > 0"));
    }
    Ok(())
}

fn check_usize_pos(val: usize, name: &str) -> Result<(), String> {
    if val == 0 {
        return Err(format!("{name} must be > 0"));
    }
    Ok(())
}
