//! Nether and end configured features (M12 rest, package F1) against the official 26.3 jar:
//! each case places one configured feature into a synthetic 5×5 chunk region of a dimension
//! (filled from a layer spec, the rest air) with a fixed legacy random, and compares the
//! placement result, the random's next value, the accepted writes (count and hash), the hash
//! of the whole region, and the block entities and entities created. The expected values come
//! from the jar run in the same setup.
//!
//! Fill spec (';'-separated layers, applied in order): `block@y0..y1` (every column),
//! `bumpy:block@base,amp` (each column from the bottom up to
//! `base + floorMod(x*7 + z*13 + (x*z)%5, amp)`), `box:block@x0,y0,z0..x1,y1,z1`, or `air`.
//!
//! `FEATURE_CASES=<file>` with `--ignored` prints the lines for every case of a case file (one
//! `<dim> <feature> <x> <y> <z> <random seed> <fill>` per line) for both seeds.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use rustc_hash::FxHashMap;

use plank_data::blocks::default_state;
use plank_data::dimension::dimension_type;
use plank_game::loot::random::RandomSource;
use plank_types::{BlockPos, ChunkPos};
use plank_world::Chunk;
use plank_worldgen::feature::level::{FeatureLevel, ProtoChunk, Trace, mix};
use plank_worldgen::feature::provider::HeightContext;
use plank_worldgen::feature::{FeatureCompiler, FeatureContext, FeatureSet};
use plank_worldgen::random::Random;
use plank_worldgen::structure::nbt::canonical_snbt;

/// The cases, one per line (format in the module docs).
const CASES: &str = "\
the_nether minecraft:glowstone_extra 8 79 8 1 minecraft:netherrack@0..40;minecraft:netherrack@80..127\n\
the_nether minecraft:glowstone_extra 0 79 0 2 bumpy:minecraft:netherrack@50,12;minecraft:netherrack@80..127\n\
the_nether minecraft:weeping_vines 8 79 8 3 minecraft:netherrack@0..40;minecraft:netherrack@80..127\n\
the_nether minecraft:basalt_pillar 8 79 8 4 minecraft:netherrack@0..40;minecraft:netherrack@80..127\n\
the_nether minecraft:basalt_pillar 3 79 -5 5 bumpy:minecraft:netherrack@50,12;minecraft:netherrack@80..127\n\
the_nether minecraft:delta 8 64 8 6 minecraft:netherrack@0..64\n\
the_nether minecraft:delta 8 62 8 7 bumpy:minecraft:netherrack@60,6\n\
the_nether minecraft:small_basalt_columns 8 65 8 8 minecraft:netherrack@0..64\n\
the_nether minecraft:small_basalt_columns 8 63 8 9 bumpy:minecraft:netherrack@60,6\n\
the_nether minecraft:large_basalt_columns 8 65 8 10 bumpy:minecraft:netherrack@58,8\n\
the_nether minecraft:large_basalt_columns 8 33 8 11 minecraft:netherrack@0..28;minecraft:lava@29..32\n\
the_nether minecraft:basalt_blobs 8 100 8 12 bumpy:minecraft:netherrack@60,8\n\
the_nether minecraft:blackstone_blobs -7 100 9 13 bumpy:minecraft:netherrack@60,8\n\
the_end minecraft:chorus_plant 8 61 8 14 minecraft:end_stone@0..60\n\
the_end minecraft:chorus_plant 8 61 8 15 minecraft:end_stone@0..60\n\
the_end minecraft:chorus_plant -3 61 5 16 minecraft:end_stone@0..60\n\
the_end minecraft:end_island 8 70 8 17 air\n\
the_end minecraft:end_island -9 60 4 18 minecraft:end_stone@0..55\n\
the_end minecraft:end_gateway_return 8 80 8 19 minecraft:end_stone@0..60\n\
the_end minecraft:end_gateway_delayed 8 80 8 20 minecraft:end_stone@0..78\n\
the_end minecraft:end_platform 100 49 0 21 minecraft:end_stone@0..50\n\
the_end minecraft:end_platform 100 49 0 22 bumpy:minecraft:end_stone@46,6\n\
the_end minecraft:end_podium_inactive 0 62 0 23 bumpy:minecraft:end_stone@58,6\n\
the_end minecraft:end_podium_active 0 62 0 24 bumpy:minecraft:end_stone@58,6\n\
the_end minecraft:end_spike 32 0 0 25 minecraft:end_stone@0..62\n\
the_end minecraft:end_spike 32 0 16 26 minecraft:end_stone@0..62\n\
the_end minecraft:end_spike 0 0 32 27 minecraft:end_stone@0..62\n\
the_end minecraft:end_spike -16 0 32 28 minecraft:end_stone@0..62\n\
the_end minecraft:end_spike -48 0 16 29 minecraft:end_stone@0..62\n\
the_end minecraft:end_spike -48 0 -16 30 minecraft:end_stone@0..62\n\
the_end minecraft:end_spike -48 0 -32 31 minecraft:end_stone@0..62\n\
the_end minecraft:end_spike -16 0 -48 32 minecraft:end_stone@0..62\n\
the_end minecraft:end_spike 0 0 -48 33 minecraft:end_stone@0..62\n\
the_end minecraft:end_spike 32 0 -32 34 minecraft:end_stone@0..62\n\
the_nether minecraft:delta 8 60 8 35 bumpy:minecraft:netherrack@60,2\n\
the_nether minecraft:large_basalt_columns 8 63 8 36 bumpy:minecraft:netherrack@58,8\n\
the_nether minecraft:large_basalt_columns 8 33 8 37 minecraft:netherrack@0..28;minecraft:lava@29..32;box:minecraft:netherrack@4,29,4..12,32,12\n\
the_nether minecraft:small_basalt_columns 8 33 8 38 minecraft:netherrack@0..28;minecraft:lava@29..32;box:minecraft:netherrack@4,29,4..12,32,12\n\
the_nether minecraft:glowstone_extra 8 79 8 39 minecraft:netherrack@80..127;box:minecraft:glowstone@6,70,6..9,72,9\n\
";

/// The jar's outcome of every case for world seed 0. `DUMMY` marks a block entity the jar keeps
/// as a placeholder until the chunk is promoted; only its position is compared.
const EXPECTED_SEED_0: &str = r#"
F 0 minecraft:glowstone_extra placed=true next=5871419814279350460 writes=30 whash=3729465428018113713 region=-7876951095286026496
F 1 minecraft:glowstone_extra placed=true next=-6960625731577553181 writes=21 whash=7646276827618508951 region=-4218954141013098073
F 2 minecraft:weeping_vines placed=true next=-5035814832432651965 writes=115 whash=1670211775643080089 region=5360667793424186711
F 3 minecraft:basalt_pillar placed=true next=5748143340037599224 writes=143 whash=8921562582195422512 region=6685406087485862928
F 4 minecraft:basalt_pillar placed=true next=-6580240572475730667 writes=99 whash=-5771778353621773393 region=-1951328315265977121
F 5 minecraft:delta placed=true next=2121321950795196088 writes=57 whash=4563967746379937955 region=3359535580161011505
F 6 minecraft:delta placed=false next=-1894902459288369262 writes=0 whash=-3750763034362895579 region=-7682561706518758941
F 7 minecraft:small_basalt_columns placed=true next=-9128762362126936966 writes=120 whash=-1864260521775815677 region=-2651520153098037711
F 8 minecraft:small_basalt_columns placed=true next=-6447356659264071285 writes=9 whash=6948971797693817588 region=4770328254284096601
F 9 minecraft:large_basalt_columns placed=false next=8220501950349663546 writes=0 whash=-3750763034362895579 region=-5133527345276501642
F 10 minecraft:large_basalt_columns placed=false next=-5263473657679273937 writes=0 whash=-3750763034362895579 region=2118653787575896516
F 11 minecraft:basalt_blobs placed=true next=4048695015774481985 writes=93 whash=6126757569331061666 region=3829747753236486075
F 12 minecraft:blackstone_blobs placed=true next=379537657348288839 writes=181 whash=-6878576115408116049 region=7510709737234503996
F 13 minecraft:chorus_plant placed=true next=-1852443904910148142 writes=33 whash=-7538839715648300664 region=1608615518035464289
F 14 minecraft:chorus_plant placed=true next=-4847804645542771268 writes=88 whash=-5060621290193063142 region=8313740764462855196
F 15 minecraft:chorus_plant placed=true next=1548234264331636432 writes=53 whash=6716595778785382432 region=343847863759078702
F 16 minecraft:end_island placed=true next=1530270151771565451 writes=123 whash=4490992901602939393 region=4592261373776243890
F 17 minecraft:end_island placed=true next=1030152034358532137 writes=516 whash=6116372826367735265 region=-435475732082070823
F 18 minecraft:end_gateway_return placed=true next=-4934676238107849831 writes=45 whash=7893462808942748588 region=-6161138820142970276
E 18 8 80 8 {Age:0L,ExactTeleport:1b,components:{},exit_portal:[I;100,50,0],id:"minecraft:end_gateway",x:8,y:80,z:8}
F 19 minecraft:end_gateway_delayed placed=true next=-4942938662781205063 writes=45 whash=7893462808942748588 region=8752746280868891689
E 19 8 80 8 DUMMY
F 20 minecraft:end_platform placed=true next=-4944591145997889191 writes=75 whash=-5250784727560249405 region=7816469932078044927
F 21 minecraft:end_platform placed=true next=-4939633692052869511 writes=51 whash=-1103083607088583699 region=-6543586192346695131
F 22 minecraft:end_podium_inactive placed=true next=-4941286175269553639 writes=153 whash=3165421092456406066 region=-421474438282443173
F 23 minecraft:end_podium_active placed=true next=-4949548595647941576 writes=117 whash=634521917368787092 region=2704634873872238560
E 23 -1 62 -1 DUMMY
E 23 -1 62 -2 DUMMY
E 23 -1 62 0 DUMMY
E 23 -1 62 1 DUMMY
E 23 -1 62 2 DUMMY
E 23 -2 62 -1 DUMMY
E 23 -2 62 0 DUMMY
E 23 -2 62 1 DUMMY
E 23 0 62 -1 DUMMY
E 23 0 62 -2 DUMMY
E 23 0 62 1 DUMMY
E 23 0 62 2 DUMMY
E 23 1 62 -1 DUMMY
E 23 1 62 -2 DUMMY
E 23 1 62 0 DUMMY
E 23 1 62 1 DUMMY
E 23 1 62 2 DUMMY
E 23 2 62 -1 DUMMY
E 23 2 62 0 DUMMY
E 23 2 62 1 DUMMY
F 24 minecraft:end_spike placed=true next=-955255873779730746 writes=6923 whash=-5566110365504696818 region=-3399705843757638818
N 24 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[4045400000000000d,4057c00000000000d,3fe0000000000000d],Rotation:[4383afe3f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 25 minecraft:end_spike placed=true next=2603182807182945766 writes=4208 whash=-9101843734975899122 region=6863542611132699669
N 25 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[4040c00000000000d,4057000000000000d,4038800000000000d],Rotation:[4383bc46f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 26 minecraft:end_spike placed=true next=7565951272863559899 writes=2061 whash=-338779522510748994 region=1875784959807913440
N 26 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[4029000000000000d,4054000000000000d,4043c00000000000d],Rotation:[4383b825f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 27 minecraft:end_spike placed=true next=-4513694554742407259 writes=7166 whash=6303294509376373389 region=-8762404969199234497
N 27 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[c029000000000000d,4058800000000000d,4043c00000000000d],Rotation:[4383a382f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 28 minecraft:end_spike placed=true next=449073910938206875 writes=3914 whash=4297252655545893629 region=-8594860635712810072
N 28 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[c040c00000000000d,4055800000000000d,4038800000000000d],Rotation:[43839f61f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 29 minecraft:end_spike placed=true next=4007512591900883387 writes=11684 whash=2246283935560431630 region=299770742993469294
N 29 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[c044c00000000000d,405a000000000000d,bfe0000000000000d],Rotation:[4383abc3f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 30 minecraft:end_spike placed=true next=8970281057581497520 writes=1913 whash=5820270179708746892 region=5837990585161473834
N 30 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[c040c00000000000d,4053400000000000d,c038800000000000d],Rotation:[4383a7a3f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 31 minecraft:end_spike placed=true next=8125273516308965922 writes=2136 whash=118132655089391230 region=-7227077690634506174
N 31 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[c029000000000000d,4054c00000000000d,c043c00000000000d],Rotation:[43830ee6f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 32 minecraft:end_spike placed=true next=-5358702091719971561 writes=4061 whash=3093062319977243185 region=-2584481275749142975
N 32 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[4029000000000000d,4056400000000000d,c043c00000000000d],Rotation:[43830ac6f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 33 minecraft:end_spike placed=true next=-1800263410757295049 writes=7409 whash=-1254116048700647977 region=-5054671237440615256
N 33 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[4040c00000000000d,4059400000000000d,c038800000000000d],Rotation:[43831728f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 34 minecraft:delta placed=true next=-3668721473601085579 writes=13 whash=-665553165689303218 region=5844685645271433449
F 35 minecraft:large_basalt_columns placed=true next=5752441165426414090 writes=204 whash=-7164281960791771574 region=-7923676052973291237
F 36 minecraft:large_basalt_columns placed=true next=3046122374848548266 writes=967 whash=-9169862254540464979 region=-2336085774041367302
F 37 minecraft:small_basalt_columns placed=true next=-5862990399363390201 writes=105 whash=-2299139643029944107 region=5579250969390364657
F 38 minecraft:glowstone_extra placed=true next=3727316740019544834 writes=139 whash=2297718601999199526 region=6523406713004121159
"#;

/// The jar's outcome of the spike cases for world seed 1234567 (the only seed-dependent ones).
const EXPECTED_SEED_1234567: &str = r#"
F 24 minecraft:end_spike placed=true next=-955255873779730746 writes=7166 whash=-4479114027594330583 region=8135447273863678454
N 24 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[4045400000000000d,4058800000000000d,3fe0000000000000d],Rotation:[4383afe3f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 25 minecraft:end_spike placed=true next=2603182807182945766 writes=1913 whash=4530098077571028376 region=-6317556035603029904
N 25 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[4040c00000000000d,4053400000000000d,4038800000000000d],Rotation:[4383bc46f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 26 minecraft:end_spike placed=true next=7565951272863559899 writes=4061 whash=-461074103685703430 region=-6025567622149854413
N 26 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[4029000000000000d,4056400000000000d,4043c00000000000d],Rotation:[4383b825f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 27 minecraft:end_spike placed=true next=-4513694554742407259 writes=11684 whash=-349116541074729506 region=-8595273796762007463
N 27 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[c029000000000000d,405a000000000000d,4043c00000000000d],Rotation:[4383a382f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 28 minecraft:end_spike placed=true next=449073910938206875 writes=3914 whash=4297252655545893629 region=-8594860635712810072
N 28 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[c040c00000000000d,4055800000000000d,4038800000000000d],Rotation:[43839f61f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 29 minecraft:end_spike placed=true next=4007512591900883387 writes=2061 whash=344238619831300180 region=-7538549590374555637
N 29 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[c044c00000000000d,4054000000000000d,bfe0000000000000d],Rotation:[4383abc3f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 30 minecraft:end_spike placed=true next=8970281057581497520 writes=7409 whash=-610359756778923540 region=-3095700176491829260
N 30 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[c040c00000000000d,4059400000000000d,c038800000000000d],Rotation:[4383a7a3f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 31 minecraft:end_spike placed=true next=8125273516308965922 writes=6923 whash=-127335005251186417 region=1869248057470780649
N 31 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[c029000000000000d,4057c00000000000d,c043c00000000000d],Rotation:[43830ee6f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 32 minecraft:end_spike placed=true next=-5358702091719971561 writes=2136 whash=5675040517101911934 region=8520527984116164755
N 32 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[4029000000000000d,4054c00000000000d,c043c00000000000d],Rotation:[43830ac6f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
F 33 minecraft:end_spike placed=true next=-1800263410757295049 writes=4208 whash=5398631312091150530 region=-2432118653013456930
N 33 {Air:300s,Fire:0s,Invulnerable:0b,Motion:[0000000000000000d,0000000000000000d,0000000000000000d],OnGround:0b,PortalCooldown:0,Pos:[4040c00000000000d,4057000000000000d,c038800000000000d],Rotation:[43831728f,00000000f],ShowBottom:1b,fall_distance:0000000000000000d,id:"minecraft:end_crystal"}
"#;

struct Outcome {
    placed: bool,
    next: i64,
    writes: u32,
    write_hash: i64,
    region: i64,
    block_entities: Vec<String>,
    entities: Vec<String>,
}

fn fill(chunk: &mut Chunk, spec: &str) {
    let pos = chunk.pos();
    let min_y = chunk.min_y();
    let max_y = min_y + i32::try_from(chunk.height()).unwrap() - 1;
    // Straight section writes (no heightmap upkeep), like a proto chunk being filled.
    let set = |chunk: &mut Chunk, x: i32, y: i32, z: i32, state: u16| {
        let index = usize::try_from((y - min_y) >> 4).unwrap();
        chunk.section_mut(index).unwrap().set_block(
            usize::try_from(x & 15).unwrap(),
            usize::try_from(y & 15).unwrap(),
            usize::try_from(z & 15).unwrap(),
            state,
        );
    };
    for layer in spec.split(';') {
        if layer.is_empty() || layer == "air" {
            continue;
        }
        if let Some(rest) = layer.strip_prefix("bumpy:") {
            let (block, numbers) = rest.split_once('@').unwrap();
            let state = default_state(block).unwrap();
            let (base, amp) = numbers.split_once(',').unwrap();
            let (base, amp): (i32, i32) = (base.parse().unwrap(), amp.parse().unwrap());
            for z in pos.z * 16..pos.z * 16 + 16 {
                for x in pos.x * 16..pos.x * 16 + 16 {
                    let top = base + (x * 7 + z * 13 + (x * z) % 5).rem_euclid(amp);
                    for y in min_y..=top.min(max_y) {
                        set(chunk, x, y, z, state);
                    }
                }
            }
        } else if let Some(rest) = layer.strip_prefix("box:") {
            let (block, corners) = rest.split_once('@').unwrap();
            let state = default_state(block).unwrap();
            let (a, b) = corners.split_once("..").unwrap();
            let parse = |text: &str| -> Vec<i32> {
                text.split(',')
                    .map(|value| value.parse().unwrap())
                    .collect()
            };
            let (a, b) = (parse(a), parse(b));
            for z in a[2]..=b[2] {
                for y in a[1]..=b[1] {
                    for x in a[0]..=b[0] {
                        if x >> 4 == pos.x && z >> 4 == pos.z && (min_y..=max_y).contains(&y) {
                            set(chunk, x, y, z, state);
                        }
                    }
                }
            }
        } else {
            let (block, range) = layer.split_once('@').unwrap();
            let state = default_state(block).unwrap();
            let (y0, y1) = range.split_once("..").unwrap();
            let y0 = y0.parse::<i32>().unwrap().max(min_y);
            let y1 = y1.parse::<i32>().unwrap().min(max_y);
            for y in y0..=y1 {
                for z in pos.z * 16..pos.z * 16 + 16 {
                    for x in pos.x * 16..pos.x * 16 + 16 {
                        set(chunk, x, y, z, state);
                    }
                }
            }
        }
    }
}

fn plains(_: i32, _: i32, _: i32) -> u32 {
    plank_worldgen::plains_biome_id()
}

fn run_case(features: &FeatureSet, world_seed: i64, line: &str) -> Outcome {
    let parts: Vec<&str> = line.split_whitespace().collect();
    let (dimension_id, sea_level) = match parts[0] {
        "the_nether" => ("minecraft:the_nether", 32),
        "the_end" => ("minecraft:the_end", 0),
        _ => ("minecraft:overworld", 63),
    };
    let feature = features
        .configured(parts[1])
        .unwrap_or_else(|| panic!("configured feature {}", parts[1]));
    let origin = BlockPos::new(
        parts[2].parse().unwrap(),
        parts[3].parse().unwrap(),
        parts[4].parse().unwrap(),
    );
    let random_seed: i64 = parts[5].parse().unwrap();
    let spec = parts.get(6).copied().unwrap_or("air");
    let dimension = dimension_type(dimension_id).unwrap();
    let biome = plank_worldgen::plains_biome_id();
    let center = origin.chunk();
    let mut chunks = FxHashMap::default();
    for dz in -2..=2 {
        for dx in -2..=2 {
            let pos = ChunkPos::new(center.x + dx, center.z + dz);
            let mut chunk = Chunk::empty(pos, dimension, biome);
            fill(&mut chunk, spec);
            chunks.insert(pos, ProtoChunk::new(chunk));
        }
    }
    let mut trace = Trace::default();
    let mut random = Random::legacy(random_seed);
    let placed = {
        let mut level = FeatureLevel::new(&mut chunks, center, world_seed, sea_level, &plains)
            .with_trace(&mut trace);
        level.trace_begin("0", parts[1]);
        let heights = HeightContext {
            min_y: level.min_y(),
            height: level.height(),
            sea_level,
        };
        let mut context = FeatureContext {
            level: &mut level,
            heights,
        };
        let placed = feature.place(&mut context, &mut random, origin);
        level.trace_finish();
        placed
    };
    let (_, _, writes, write_hash) = trace.entries[0].clone();
    let mut region = 0xcbf2_9ce4_8422_2325_u64;
    let mut block_entities = Vec::new();
    let mut entities = Vec::new();
    for dz in -2..=2 {
        for dx in -2..=2 {
            let proto = &chunks[&ChunkPos::new(center.x + dx, center.z + dz)];
            let hash = plank_worldgen::pipeline::chunk_block_hash(&proto.chunk);
            #[allow(clippy::cast_possible_truncation)]
            {
                region = mix(region, hash as i32);
                region = mix(region, (hash.cast_unsigned() >> 32) as i32);
            }
            for entity in proto.chunk.block_entities().live().values() {
                let x = entity.nbt.int("x").unwrap_or_default();
                let y = entity.nbt.int("y").unwrap_or_default();
                let z = entity.nbt.int("z").unwrap_or_default();
                let text = canonical_snbt(&plank_nbt::Tag::Compound(entity.nbt.clone()));
                block_entities.push(format!("{x} {y} {z} {text}"));
            }
            for entity in &proto.entities {
                entities.push(canonical_snbt(&plank_nbt::Tag::Compound(entity.clone())));
            }
        }
    }
    block_entities.sort();
    entities.sort();
    Outcome {
        placed,
        next: random.next_long(),
        writes,
        write_hash,
        region: region.cast_signed(),
        block_entities,
        entities,
    }
}

fn print_case(index: usize, outcome: &Outcome, feature: &str) {
    println!(
        "F {index} {feature} placed={} next={} writes={} whash={} region={}",
        outcome.placed, outcome.next, outcome.writes, outcome.write_hash, outcome.region
    );
    for entity in &outcome.block_entities {
        println!("E {index} {entity}");
    }
    for entity in &outcome.entities {
        println!("N {index} {entity}");
    }
}

#[test]
#[ignore = "prints the outcome of every case of FEATURE_CASES"]
fn print_feature_cases() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let path = std::env::var("FEATURE_CASES").unwrap_or_else(|_| "../../f1-cases.txt".to_owned());
    if !std::path::Path::new(&path).exists() {
        return;
    }
    let features = FeatureCompiler::builtin().unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    for seed in [0, 1_234_567] {
        println!("SEED {seed}");
        let lines = text
            .lines()
            .filter(|line| !line.trim().is_empty() && !line.starts_with('#'));
        for (index, line) in lines.enumerate() {
            let outcome = run_case(&features, seed, line);
            print_case(index, &outcome, line.split_whitespace().nth(1).unwrap());
        }
    }
}

/// The outcome of a case as the jar's lines: `F`, then `E` (block entities) and `N` (entities).
fn outcome_lines(index: usize, feature: &str, outcome: &Outcome) -> Vec<String> {
    let mut lines = vec![format!(
        "F {index} {feature} placed={} next={} writes={} whash={} region={}",
        outcome.placed, outcome.next, outcome.writes, outcome.write_hash, outcome.region
    )];
    lines.extend(
        outcome
            .block_entities
            .iter()
            .map(|e| format!("E {index} {e}")),
    );
    lines.extend(outcome.entities.iter().map(|e| format!("N {index} {e}")));
    lines
}

/// Runs the cases `wanted` selects for `seed` and compares them with `expected`.
fn check(seed: i64, expected: &str, wanted: impl Fn(&str) -> bool) {
    let features = FeatureCompiler::builtin().unwrap();
    let mut failures = Vec::new();
    let mut checked = 0;
    for (index, line) in CASES.lines().enumerate() {
        if !wanted(line) {
            continue;
        }
        checked += 1;
        let feature = line.split_whitespace().nth(1).unwrap();
        let outcome = run_case(&features, seed, line);
        let actual = outcome_lines(index, feature, &outcome);
        let jar: Vec<&str> = expected
            .lines()
            .filter(|l| l.split_whitespace().nth(1) == Some(&index.to_string()))
            .collect();
        assert!(!jar.is_empty(), "no expected lines for case {index}");
        // A jar placeholder (`DUMMY`) matches any block entity at its position.
        let placeholders: Vec<String> = jar
            .iter()
            .filter(|l| l.ends_with(" DUMMY"))
            .map(|l| l.trim_end_matches(" DUMMY").to_owned())
            .collect();
        let actual: Vec<String> = actual
            .into_iter()
            .map(|l| {
                let position = l.split_whitespace().take(5).collect::<Vec<_>>().join(" ");
                // Paper marks feature-placed spike crystals with its generated tag; the
                // vanilla jar's saved form has no such key. (The tag itself is asserted
                // in the feature's own unit test.)
                let l = l.replace(",Paper.GeneratedByDragonFight:1b", "");
                if l.starts_with("E ") && placeholders.contains(&position) {
                    format!("{position} DUMMY")
                } else {
                    l
                }
            })
            .collect();
        if actual.iter().map(String::as_str).ne(jar.iter().copied()) {
            failures.push(format!(
                "case {index} ({line}):\n  jar:   {}\n  plank: {}",
                jar.join("\n         "),
                actual.join("\n         ")
            ));
        }
    }
    assert!(checked > 0);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn nether_features_match_the_jar() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(0, EXPECTED_SEED_0, |line| line.starts_with("the_nether "));
}

#[test]
fn end_features_match_the_jar() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(0, EXPECTED_SEED_0, |line| {
        line.starts_with("the_end ") && !line.contains("minecraft:end_spike ")
    });
}

#[test]
fn end_spikes_match_the_jar_for_two_seeds() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let spikes = |line: &str| line.contains("minecraft:end_spike ");
    check(0, EXPECTED_SEED_0, spikes);
    check(1_234_567, EXPECTED_SEED_1234567, spikes);
}
