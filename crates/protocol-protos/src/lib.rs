//! Steam protobuf message and enum types used by XRFarm, generated
//! with prost from Valve's `.proto` files, based on steamkit-rs-protos
//! v1.1.1; see the repository README for provenance and license credits.
//! Only the `steam` and `gc` sets are kept; the per-game sets were trimmed.

pub mod gc {
    include!(concat!(env!("OUT_DIR"), "/gc/gc.rs"));
}

pub mod steam {
    include!(concat!(env!("OUT_DIR"), "/steam/steam.rs"));
}
