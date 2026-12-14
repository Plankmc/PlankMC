//! Golden values for the random and noise primitives (M12, layer 2), sampled from the official
//! 26.3 server jar at fixed seeds and coordinates and committed as compact bit patterns. A value
//! differing from vanilla in the last `f32`/`f64` ulp is a bug.
//!
//! The oracle is `net.minecraft.world.level.levelgen` (`XoroshiroRandomSource`,
//! `LegacyRandomSource`, `PositionalRandomFactory`) and `net.minecraft.world.level.levelgen.synth`
//! (`PerlinNoise`, `SimplexNoise`, `NormalNoise`, `BlendedNoise`); the harness that produced these
//! values lives only in the job that ran it, never in the repository.

// The golden literals are exact Java bit patterns; separators would only obscure them.
#![allow(clippy::unreadable_literal)]

use plank_game::environment::noise::SimplexNoise;
use plank_worldgen::noise::{BlendedNoise, Noise, NormalNoise, PerlinNoise};
use plank_worldgen::random::{Random, RandomSource};

/// `new XoroshiroRandomSource(seed); setSeed(seed)` then the draw sequences.
fn xoroshiro_seeded(seed: i64) -> Random {
    let mut random = Random::xoroshiro(seed);
    random.set_seed(seed);
    random
}

/// `new LegacyRandomSource(seed); setSeed(seed)`.
fn legacy_seeded(seed: i64) -> Random {
    let mut random = Random::legacy(seed);
    random.set_seed(seed);
    random
}

/// The 3D coordinates the noise samples are taken at (spread over several magnitudes).
const COORDS3: [(f64, f64, f64); 7] = [
    (0.0, 0.0, 0.0),
    (1.0, 1.0, 1.0),
    (0.5, -0.5, 0.25),
    (12.34, -56.78, 123.456),
    (-987.65, 123_456.789, -0.001),
    (1_000_000.0, -1_000_000.0, 1_000_000.0),
    (30_000_000.0, 64.0, -30_000_000.0),
];

/// The 2D coordinates the simplex noise is sampled at.
const COORDS2: [(f64, f64); 6] = [
    (0.0, 0.0),
    (1.0, 1.0),
    (0.5, -0.5),
    (123.456, -987.65),
    (1_000_000.0, -1_000_000.0),
    (30_000_000.0, -30_000_000.0),
];

/// The block columns the blended noise is sampled at.
const BLOBS: [(i32, i32, i32); 5] = [
    (0, 0, 0),
    (100, 64, 100),
    (16, -60, -16),
    (123_456, -123_456, 9999),
    (29_999_984, 64, -29_999_984),
];

/// `Float.floatToIntBits`: the bit pattern of a `f32`, as a Java `int`.
fn fbits(value: f32) -> i32 {
    value.to_bits().cast_signed()
}

fn assert_long(random: &mut Random, expected: i64) {
    assert_eq!(random.next_long(), expected);
}

fn assert_int(random: &mut Random, expected: i32) {
    assert_eq!(random.next_int(), expected);
}

fn assert_double(random: &mut Random, expected_bits: u64) {
    assert_eq!(random.next_double().to_bits(), expected_bits);
}

fn assert_float(random: &mut Random, expected_bits: u32) {
    assert_eq!(random.next_float().to_bits(), expected_bits);
}

fn assert_boolean(random: &mut Random, expected: bool) {
    assert_eq!(random.next_boolean(), expected);
}

fn assert_bounded(random: &mut Random, bound: i32, expected: i32) {
    assert_eq!(random.next_int_bounded(bound), expected);
}

#[test]
fn xoroshiro_sequences_match_vanilla() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases = [
        (
            0i64,
            [
                3038984756725240190,
                -4488466507718817201,
                2580246964726523411,
                -7334721235132861945,
                -3770814357355341087,
            ],
            [781697906, 342195906, 120408712, 723034405, 1693958574],
            [
                4598196768168590638,
                4606660424093044649,
                4590121805352463168,
                4605258240261151992,
                4606527274087309708,
            ],
            [1039130408, 1056312376, 1049744580, 1061507146, 1041305064],
            [true, false, false, true, true],
            [1, 4, 3],
        ),
        (
            1_234_567i64,
            [
                -804926673978931997,
                8684500993480467864,
                -2810130353721658902,
                7250599502457293100,
                -3863650469893900618,
            ],
            [174594044, -1287426814, 736419093, -1564913515, 164644504],
            [
                4602707009969042301,
                4603831244117402477,
                4584078476070223936,
                4603356416442726936,
                4606204472154317792,
            ],
            [1053101990, 1062981199, 1055691082, 1049592074, 1064716842],
            [false, false, false, false, true],
            [9, 7, 3],
        ),
        (
            -4_172_144_997_902_289_642i64,
            [
                -517336468233864830,
                7814656566358612969,
                -7584792740764073041,
                6984329670976138854,
                3161506360314859283,
            ],
            [-1727007620, -1156609697, -1876988645, 880652341, -251456132],
            [
                4601039145571735392,
                4605595262737969113,
                4595943149881026076,
                4603681447942475755,
                4605878733002660236,
            ],
            [1064307437, 1060479188, 1037543664, 1065238173, 1054352418],
            [true, false, true, false, false],
            [5, 0, 7],
        ),
    ];
    for (seed, longs, ints, doubles, floats, bools, bounded) in cases {
        let mut random = xoroshiro_seeded(seed);
        for i in 0..5 {
            assert_long(&mut random, longs[i]);
            assert_int(&mut random, ints[i]);
            assert_double(&mut random, doubles[i]);
            assert_float(&mut random, floats[i]);
            assert_boolean(&mut random, bools[i]);
        }
        for expected in bounded {
            assert_bounded(&mut random, 10, expected);
        }
    }
}

#[test]
fn legacy_sequences_match_vanilla() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases = [
        (
            0i64,
            [
                -4962768465676381896,
                2158390814503909950,
                -279624296851435688,
                5772649832669734744,
                -8361175665883705505,
            ],
            [1033096058, -938301587, -518907128, 1580443894, -152527805],
            [
                4603636691722923599,
                4599674348956770052,
                4582310112612693216,
                4594449901656525476,
                4603245819428470582,
            ],
            [1050557408, 1053112196, 1043608384, 1019108832, 1048672740],
            [true, true, false, false, true],
            [2, 5, 3],
        ),
        (
            1_234_567i64,
            [
                4479487219837818905,
                -1014915675782098209,
                1779131701341509365,
                867398671930510575,
                -990942020093912600,
            ],
            [
                -1065072994,
                1423531889,
                -2043353683,
                -187882765,
                -2057884579,
            ],
            [
                4601735374962029656,
                4596879735887262828,
                4594557268453559408,
                4602762222559293473,
                4606745561849961464,
            ],
            [1050027714, 1056002746, 1058397770, 1054014354, 1064171495],
            [true, false, false, false, false],
            [6, 0, 2],
        ),
        (
            -4_172_144_997_902_289_642i64,
            [
                5916430096470362173,
                -2234600713039436738,
                -7029339735425275527,
                9063672661661825118,
                -9212304807561786562,
            ],
            [473531550, 1053248041, 2044044106, -1551200117, 1255911977],
            [
                4603813866365753221,
                4603216982852511297,
                4594194575908067820,
                4600071233940472170,
                4603663061034429254,
            ],
            [1042798592, 1064388881, 1065342203, 1061526611, 1046853568],
            [true, true, false, false, true],
            [5, 7, 8],
        ),
    ];
    for (seed, longs, ints, doubles, floats, bools, bounded) in cases {
        let mut random = legacy_seeded(seed);
        for i in 0..5 {
            assert_long(&mut random, longs[i]);
            assert_int(&mut random, ints[i]);
            assert_double(&mut random, doubles[i]);
            assert_float(&mut random, floats[i]);
            assert_boolean(&mut random, bools[i]);
        }
        for expected in bounded {
            assert_bounded(&mut random, 10, expected);
        }
    }
}

#[test]
fn xoroshiro_positional_factory_matches_vanilla() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut random = Random::xoroshiro(1_234_567);
    let factory = random.fork_positional();

    let mut at = factory.at(0, 0, 0);
    assert_long(&mut at, -1136817214939311809);
    assert_long(&mut at, 8329829210881815827);
    assert_long(&mut at, -7541678047537214207);
    assert_int(&mut at, -80782086);
    assert_int(&mut at, 1280469182);

    let mut at = factory.at(123, -456, 7890);
    assert_long(&mut at, -7615339630640341292);
    assert_long(&mut at, -5493598440369792856);
    assert_long(&mut at, 876349321543984101);
    assert_int(&mut at, -1714024468);
    assert_int(&mut at, 766061047);

    let mut hash = factory.from_hash_of("minecraft:octave_-7");
    assert_long(&mut hash, 7068532350816557794);
    assert_long(&mut hash, 4007464510482764341);
    assert_long(&mut hash, -994300618466627652);
    assert_int(&mut hash, 1524999464);
    assert_int(&mut hash, -1575583206);

    let mut hash = factory.from_hash_of("minecraft:terrain");
    assert_long(&mut hash, -2114056312817719262);
    assert_long(&mut hash, 2700261505697806428);
    assert_long(&mut hash, -7899499357981903148);
    assert_int(&mut hash, 1236022899);
    assert_int(&mut hash, 85731172);

    let mut seeded = factory.from_seed(42);
    assert_long(&mut seeded, -1136817214947700443);
    assert_long(&mut seeded, 8351221309111825835);
    assert_long(&mut seeded, -7585588631382864535);
    assert_int(&mut seeded, -60357726);
    assert_int(&mut seeded, -851023072);
}

#[test]
fn legacy_positional_factory_matches_vanilla() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut random = Random::legacy(1_234_567);
    let factory = random.fork_positional();

    let mut at = factory.at(0, 0, 0);
    assert_long(&mut at, -125340019450907623);
    assert_long(&mut at, 3299849487301026350);
    assert_long(&mut at, 8305808120663921767);
    assert_int(&mut at, 44647869);
    assert_int(&mut at, 1148352777);

    let mut at = factory.at(123, -456, 7890);
    assert_long(&mut at, -4073357190613666265);
    assert_long(&mut at, 8530933262959299795);
    assert_long(&mut at, -3639894096764688375);
    assert_int(&mut at, 404458691);
    assert_int(&mut at, 1380136654);

    let mut hash = factory.from_hash_of("minecraft:octave_-7");
    assert_long(&mut hash, -6174879643924938525);
    assert_long(&mut hash, 5917581258984313758);
    assert_long(&mut hash, -3088257483690721818);
    assert_int(&mut hash, 1982300004);
    assert_int(&mut hash, -605628990);

    let mut hash = factory.from_hash_of("minecraft:terrain");
    assert_long(&mut hash, 78916584777409001);
    assert_long(&mut hash, 8565302004096576020);
    assert_long(&mut hash, -6414775125181810889);
    assert_int(&mut hash, 1371784329);
    assert_int(&mut hash, -214080067);

    let mut seeded = factory.from_seed(42);
    assert_long(&mut seeded, -5025562857975149833);
    assert_long(&mut seeded, -5843495416241995736);
    assert_long(&mut seeded, 5694868678511409995);
    assert_int(&mut seeded, 1190043011);
    assert_int(&mut seeded, -1255373459);
}

/// Samples a 3D noise at every coordinate and returns the `floatToIntBits` of each.
fn sample3(noise: &dyn Noise) -> Vec<i32> {
    COORDS3
        .iter()
        .map(|&(x, y, z)| fbits(noise.get(x, y, z)))
        .collect()
}

#[test]
fn perlin_matches_vanilla() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut random = Random::xoroshiro(1_234_567);
    let noise = PerlinNoise::new(&mut random);
    assert_eq!(
        sample3(&noise),
        [
            -1123684448,
            -1098333609,
            -1118241386,
            1037434110,
            -1099239614,
            -1093506962,
            1044499320
        ]
    );

    let mut random = Random::legacy(1_234_567);
    let noise = PerlinNoise::new(&mut random);
    assert_eq!(
        sample3(&noise),
        [
            1048958967,
            -1109463294,
            -1131781728,
            -1088650360,
            -1098393706,
            1056326191,
            -1093236360
        ]
    );
}

#[test]
fn simplex_matches_vanilla() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut random = Random::xoroshiro(1_234_567);
    let noise = SimplexNoise::new(&mut random, false);
    let get2: Vec<i32> = COORDS2
        .iter()
        .map(|&(x, y)| fbits(noise.get(x, y)))
        .collect();
    assert_eq!(
        get2,
        [
            -1092824855,
            1057864379,
            -1087518193,
            1052898274,
            -1092008021,
            1049760129
        ]
    );
    let get3: Vec<i32> = COORDS3
        .iter()
        .map(|&(x, y, z)| fbits(noise.get3(x, y, z)))
        .collect();
    assert_eq!(
        get3,
        [
            -1101072805,
            1026908468,
            1040028128,
            -1116355882,
            -1088875298,
            1041944416,
            1047136989
        ]
    );

    let mut discarded_random = Random::xoroshiro(1_234_567);
    let discarded = SimplexNoise::new(&mut discarded_random, true);
    let discard: Vec<i32> = [(0.0, 0.0, 0.0), (1.0, 2.0, 3.0), (-12.5, 0.5, 99.25)]
        .iter()
        .map(|&(x, y, z)| fbits(discarded.get3(x, y, z)))
        .collect();
    assert_eq!(discard, [0, 0, -1095453471]);

    let mut random = Random::legacy(1_234_567);
    let noise = SimplexNoise::new(&mut random, false);
    let get2: Vec<i32> = COORDS2
        .iter()
        .map(|&(x, y)| fbits(noise.get(x, y)))
        .collect();
    assert_eq!(
        get2,
        [
            -1090205801,
            -1092398825,
            -1089997113,
            -1108428880,
            -1151445402,
            1024687718
        ]
    );
    let get3: Vec<i32> = COORDS3
        .iter()
        .map(|&(x, y, z)| fbits(noise.get3(x, y, z)))
        .collect();
    assert_eq!(
        get3,
        [
            1058426391,
            1056052126,
            -1126475801,
            -1088190592,
            1033033463,
            -1091158874,
            1056324297
        ]
    );

    let mut discarded_random = Random::legacy(1_234_567);
    let discarded = SimplexNoise::new(&mut discarded_random, true);
    let discard: Vec<i32> = [(0.0, 0.0, 0.0), (1.0, 2.0, 3.0), (-12.5, 0.5, 99.25)]
        .iter()
        .map(|&(x, y, z)| fbits(discarded.get3(x, y, z)))
        .collect();
    assert_eq!(discard, [0, 0, 1041643800]);
}

#[test]
fn normal_noise_matches_vanilla() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut random = Random::xoroshiro(1_234_567);
    let noise = NormalNoise::create_parity(-7, &[1.0, 1.0, 1.0]).create(&mut random);
    assert_eq!(
        sample3(&noise),
        [
            -1090648896,
            -1091339702,
            -1090500243,
            -1106661960,
            1041278543,
            -1096409742,
            1034861633
        ]
    );

    let mut random = Random::xoroshiro(1_234_567);
    let noise = NormalNoise::create_parity(-7, &[1.0, 1.0, 2.0, 1.0, 1.0]).create(&mut random);
    assert_eq!(
        sample3(&noise),
        [
            -1089320445,
            -1089568105,
            -1089103184,
            -1100029711,
            1038405416,
            -1098172280,
            1029908995
        ]
    );

    let mut random = Random::legacy(1_234_567);
    let noise = NormalNoise::create_parity(-7, &[1.0, 1.0, 1.0]).create(&mut random);
    assert_eq!(
        sample3(&noise),
        [
            1031010180,
            1032635769,
            1029662642,
            1039563305,
            -1131958160,
            1046797797,
            1034149739
        ]
    );

    let mut random = Random::legacy(1_234_567);
    let noise = NormalNoise::create_parity(-7, &[1.0, 1.0, 2.0, 1.0, 1.0]).create(&mut random);
    assert_eq!(
        sample3(&noise),
        [
            1046677536,
            1045725113,
            1045996493,
            -1122106336,
            -1130153008,
            1050711283,
            1044328065
        ]
    );
}

#[test]
fn blended_noise_matches_vanilla() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let settings = [
        (0.25, 0.125, 80.0, 160.0, 8.0),
        (0.25, 0.375, 80.0, 60.0, 8.0),
        (0.25, 0.25, 80.0, 160.0, 4.0),
    ];
    let expected = [
        // xoroshiro: overworld, nether, end.
        [
            1049490188,
            -1103309311,
            -1092286328,
            -1091087184,
            1035557366,
        ],
        [
            1049490188,
            -1110162084,
            -1103259756,
            -1129645346,
            1040553813,
        ],
        [1049490188, -1098014954, -1096318355, 1047944100, 1017902224],
        // legacy: overworld, nether, end.
        [
            -1110718766,
            1045926790,
            -1105113959,
            -1102128288,
            1035200802,
        ],
        [-1110718766, 1045339447, -1109318548, 1027001572, 1048726958],
        [-1110718766, 1043816082, -1106995525, 1050841623, 1048895741],
    ];
    for (index, &(xz_scale, y_scale, xz_factor, y_factor, smear)) in settings.iter().enumerate() {
        for algo in [true, false] {
            let mut random = if algo {
                Random::xoroshiro(1_234_567)
            } else {
                Random::legacy(1_234_567)
            };
            let blended = BlendedNoise::new(xz_scale, y_scale, xz_factor, y_factor, smear);
            let sampler = blended.compile(&mut random);
            let got: Vec<i32> = BLOBS
                .iter()
                .map(|&(x, y, z)| fbits(sampler.sample(x, y, z)))
                .collect();
            let want = expected[if algo { index } else { index + 3 }];
            assert_eq!(got, want, "settings {index} algo {algo}");
        }
    }
}
