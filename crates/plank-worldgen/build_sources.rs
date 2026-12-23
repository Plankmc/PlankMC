// What `build.rs` fingerprints, relative to this crate: the code and data the ring search
// runs, and what decides how they are built. Included by the build script and by the test
// that checks the list still covers what the search code names.
const SOURCES: [&str; 14] = [
    "src",
    "../plank-data/src",
    "../plank-types/src",
    "../plank-game/src/environment/noise.rs",
    "../plank-game/src/loot/random.rs",
    "../plank-game/src/world/random.rs",
    "build.rs",
    "build_sources.rs",
    "Cargo.toml",
    "../plank-data/Cargo.toml",
    "../plank-types/Cargo.toml",
    "../plank-game/Cargo.toml",
    "../../Cargo.toml",
    "../../Cargo.lock",
];
