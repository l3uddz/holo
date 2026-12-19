//! GitHub releases, checksums and bounded archive reads.

mod github;
mod release;

pub use github::{Client, RateLimited};
pub use release::{
    Asset, Assets, Limited, Release, SUMS_LIMIT, Version, assets, check_sum, expected_sum,
    verify_sum,
};
