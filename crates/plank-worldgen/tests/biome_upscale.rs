//! The 26.4 block biomes ([`upscale_biomes`]) against the official 26.4 server.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;

use plank_data::dimension::DimensionType;
use plank_data::{GameVersion, game_data};
use plank_game::environment::biome_zoom::{hashed_seed, zoomed_cell};
use plank_types::{BlockPos, ChunkPos};
use plank_world::{Chunk, ContainerKind, PalettedContainer};
use plank_worldgen::biome_upscale::{cell_block, clamp_cell, upscale_biomes};
use plank_worldgen::feature::level::ProtoChunk;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};

/// `(dimension, line)`; a line is what the `upscale:` case of `xtask/probe/DecorationGolden.java`
/// printed on the official server: seed, chunk x and z, the numbers of biomes in the lowest, the
/// highest and the fullest section, then one hash per section of its 4096 biome names (Y, Z, X).
/// Both end sections hold several biomes on the chunk's side faces.
const OFFICIAL: &[(&str, &str)] = &[
    (
        "overworld",
        "1234567890 10 -20 3 2 3 -5776206595632356291 7002686861966971745 3607511288552047397 5410389453945764571 -6881853932641936786 -4843314483654658357 -427760836137350780 6485167624611928708 -7555588734248868846 -2262054439469753240 -3320746483935750242 1178112856965371005 -2624674097251935544 1531393227529727485 4441241081118999451 7580510172498632225 4478127284018564714 2896729857668801974 -8113610387126077477 -7895525236618630408 -7525827472119274581 3021304564429346728 1623450274212602342 -1035107564380953148",
    ),
    (
        "overworld",
        "1234567890 11 -20 2 2 3 -7922099389455065826 -8542674221086048873 3607511288552047397 3607511288552047397 -4578842356275291516 20206314934522149 -8774563441573707812 888114231425001362 -3078889635049176906 8649576108020851352 -4284510615376536357 -6846319773554889551 -77183299143679895 -2041402963713023474 -4406044308631927970 -3687735968948987534 2056594130577855790 6195309814969178098 666689197618897971 8141642493476333571 -5809953645060269706 8703071217883667411 2024885158959176809 -214579817769107239",
    ),
    (
        "overworld",
        "1234567890 12 -20 2 2 3 -8104404356148451206 -1829238736929838888 3607511288552047397 3607511288552047397 -6123353889026951967 8326775175560019704 2267210735726130875 7817752458206514805 1560727935607739358 1339189390107029825 -8033739439216436647 8358264763877002424 1735994199379359710 -5755030062965556466 -139873438723372936 5161892336221276891 9204077863461367815 -4690188914725633889 -2828983002070539483 -6185275513226081 9111809798021187240 6218542624282686182 8424717420035455110 -4064434298930472081",
    ),
    (
        "overworld",
        "-77 -12 -20 2 3 3 -578693803863211769 -550854638344640249 993686654430271815 8625582357641482663 5613572121620570279 7177921875148980325 205381727395335269 6531339983074004199 -7254691515138537755 -7418994550933843417 8457061258299180229 -7462290399342832601 -6947552955489007392 1937896498867471589 -1050249365940558425 -5519598073506045273 8957985253706786245 -9138866262754392505 -5973440625813129273 3098595787094672487 -7256834071536856684 4847798449702434917 -3604062096465742249 -3710550310421959261",
    ),
    (
        "overworld",
        "-77 -11 -20 4 4 5 3142547934829057829 -5215417609310594738 -4877716135479684934 -6514304764978283029 5213255513167238940 -1968287940439384033 5243832091010514946 759876121129428209 -8453433292891629197 -6878545542411203089 -8075712330899065837 4586559957548898257 3811121732347016168 3261049304394226821 1984158354697104287 -1129255722264713347 3333377203559087493 -4813211801292802613 8361847805603356873 7164864131229946501 -601829226035054060 1923754019442436482 3749235633373002607 305185876177711569",
    ),
    (
        "overworld",
        "-77 -10 -20 3 2 4 8530188195722530224 1886496081081071771 5492307196906842164 -7841764815573821835 -4700030073700533257 -6292106991490990458 -4997594971746918042 2621359903532223371 -3014501817915133763 5720121840465760791 -1575077843192813871 -1187861627169062712 2890770653453369963 5982449203483416819 -6285882621033231277 6675690787179489597 6043006418487435094 -2832164753199455805 7014432653518967723 -6496911432555468611 -6911903193707573948 -631235607682093828 2849538964016028107 -7806592079055642331",
    ),
    (
        "nether",
        "42 13 -15 3 2 3 5726491155633688520 1647115667799095562 -3041946908403241166 -2619235650550488167 311576188712810813 -7112178399494396394 -5199930290332496608 8881545216021978661 -5843816829990353614 5451730419051145708 -2748485672779596331 -7166064219712298059 -7126105784831218333 -8450703709762099100 -7519928247939907954 -4048641286554944934",
    ),
    (
        "nether",
        "42 14 -15 3 3 3 4294891846157837257 4359987425700491655 -842732534020531380 3179788404328002384 -6576485291606795319 7133811863174302998 -4289244593847288390 8792513895724203237 -6655178805340330566 -6102559526629771740 4291501855589251726 5775462408017913792 1711733046071396706 234254690592019150 2087674988963248205 3237269715715934246",
    ),
    (
        "nether",
        "42 -1 -13 3 3 3 -6099577398850182890 8181629825538566774 -8038470235392888114 -4183186741873022680 -5514219479548931755 -5980098162438310935 1901961995970257408 4017085736160455728 -8701289853377230446 -3211705373737945284 -6679588771246325368 6449136697952327110 4265648122130335734 -8709375083997627855 3540982292770589376 2700811686286074982",
    ),
];

/// The same, for a chunk whose eight neighbours are finished and have dropped their noise biomes
/// (`upscale:...:finished`). After the seed and the chunk comes the number of blocks whose biome
/// depends on block 319, not 316, answering for a neighbour above the world; then the hashes.
const OFFICIAL_FINISHED: &[(&str, &str)] = &[
    (
        "overworld",
        "1234567890 -24 -30 1 -918007000915078663 -3802186288448570883 4967198380316697926 -2006109752072799961 1668087842127966266 -8553197897406084944 9174249260537554824 -4174866799419613553 6085581873307944689 -1594898162041284256 -2598578849674364657 272888492811134990 6092924534636067537 -5578126776665391620 5982968591468768171 2213663429553417536 -6747637915835316149 3783930747527263481 -6978627446093786179 -7292556319610707714 -6202467991766835567 538792928190683584 -6248844440522933862 893243985466545512",
    ),
    (
        "overworld",
        "1234567890 -23 -29 8 207209559569622723 3175517275024368648 9007237785450638513 4760150763307096214 -8192491148418455961 -7044912482266614091 -7128902496703152732 -2940078851543280048 -5854942879682410672 741852620859211968 730369305464379029 661659424538836104 853247089831491278 -1376752714903784797 1199518351020554504 6355277790711347272 5499832696776428285 6542386063626068210 6960922432866999142 -2736163314446440878 6067612364339919200 -1949960791862748506 -648403826079925511 -5830983963912151377",
    ),
    (
        "overworld",
        "-77 15 -30 1 9010109400800482494 -3213976821357079854 1657650410920275694 6462287802468398543 -7442180789169462871 -3949921910699697616 4489145768782048146 -8771371219855078590 7982797019572632201 -6407535898858480980 1582664916934674937 6839447635175458554 3584753562360088087 -953928727442690969 -1516239626112761280 -8282133897867451394 -6021050091521633993 -7637888028581258584 7855082178262032219 -5962963224365349385 2349995863024578320 -4873348941491504864 4068740417744391957 -4934399650981435127",
    ),
    (
        "overworld",
        "-77 -29 -29 3 4069758213281968839 8877478098439287807 2870782804633858877 -3068229351196451583 3845512512246632929 -3843864258458577217 8539998426895500127 -8561322443959655387 -2476126483638399551 2033946199525812739 -8424233534002689919 6320630926786481099 7989910272781532903 1803644310604723453 -8077412684490128637 486169647205781055 -8699821873103997329 -7354103038146776627 -5528106287242847383 -3224802486747113875 -6221275878917020953 1343724168469478125 6919761324916828299 -6928280524902780765",
    ),
    (
        "overworld",
        "42 -29 -30 1 -7339564719506562695 -6178999302150946535 -7861555526019824647 4571127853525951742 5915314703544177480 6976205886207782263 2464294529964805713 -8852690293774630231 -4878109659473983131 -6157005862480935323 6768460877865820929 -5805268018194058055 9087008849578414573 -7417795524793612611 6552891699441535285 7659095662538790289 2665840275826424405 4786848283606916629 -6860094386476639967 -2101508645118251295 -255756722349112315 -8582849211661742943 5222768103615421173 4112239924738698461",
    ),
    (
        "overworld",
        "42 -28 -30 2 8277931364979773257 -16143855160068499 861390021845043073 -4481407104760787707 3678799739116741509 9104007178102432513 -8015242432083537991 103093827986876849 -1818680586173490791 -212943538363526183 -8914267550937633567 7801871677860358661 70541229040934437 8499226853756149097 2487385629962381921 8206065305491459101 -482141159826446631 8021583240238938677 3264149743857842309 4387706726241101565 -8670332771288349675 -2300568713259955095 -6423538931754181979 -1189502261604695547",
    ),
    (
        "nether",
        "42 0 5 1 1967101548825822856 4547399341238344583 -6137736793680718173 8331309584593296451 3241958613315564423 59251688668091396 8102430857020226201 7864660388097948302 7336814529272179461 -709715759534389479 2405251094680970220 -5368559770615461595 9194472936315452358 -1197147969237816610 8041965407174101090 5184777810365399118",
    ),
    (
        "nether",
        "42 1 8 1 3131116535492178099 1411362481995245422 1358984804063677761 1489182746733882100 -6230061393931225059 -3523036954945723823 -7069460773314515735 -102026085953164038 -5633970113633444437 4690246099521784187 652144167121568535 7968347647743185845 -1086065646595376147 3802764064993387049 8275668161509054872 -2214089850572752751",
    ),
    (
        "nether",
        "42 3 13 11 7367485453710383643 9109745245592251424 -232869936244341531 -1024330607612181895 -2803033762418312138 6578813685125162938 7115202801216475480 -5169839671001284433 1126990344508218039 -5821610200681418378 -5443881747797988153 3031687308368390960 8738239004545498353 -5451891941996709258 -3406150671761411533 -1296465554174662523",
    ),
    (
        "end",
        "42 52 48 5 4810252324590677901 -7616965934303067645 -641148929811190725 -8365823866476738100 -3564299949282933564 -2109594425257913016 4698639024582541693 4633835036654194521 -3670167081905010067 4069580524284089917 1990889679973992519 8308037702560364053 7803921520825701122 -3027652962501643144 -4378093176044546588 1037938523533343936",
    ),
    (
        "end",
        "42 65 48 1 5101761984079559446 -8790425909764785986 5023899185177555582 -4226149050143979546 -4366954683692675289 7060193249705136894 8556443106937641432 5064264164575178785 7787699705310424688 6885932565407109059 -3840819968084595960 -3612423977958191079 -8492658615892589318 7933910880305357340 7584208865664839235 -4515210456681649939",
    ),
    (
        "end",
        "0 -43 -48 1 4450642959379739579 5840586532820500866 4102162377742184694 -3181725146622014532 4587708669690111681 3683936373737972953 -165519891696612324 -7962289207823551089 -1946170282361401755 426878234969121513 -5903131902155487292 -6912334726742070652 -3962193152825654913 -5846210965411412744 6510457606586233250 -8942716352022541970",
    ),
];

fn name_hash(biomes: &[u32]) -> i64 {
    let names = plank_data::registry::synced_registry("minecraft:worldgen/biome").unwrap();
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for biome in biomes {
        for byte in names.entry(*biome).unwrap().bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash.cast_signed()
}

/// The official upscale hashes of a chunk's sections: one hash per section over its 4096
/// block biome names, Y then Z then X.
fn section_hashes(chunk: &Chunk) -> Vec<i64> {
    chunk
        .sections()
        .iter()
        .map(|section| {
            let values: Vec<u32> = (0..4096).map(|at| section.biomes().get(at)).collect();
            name_hash(&values)
        })
        .collect()
}

/// A 26.4 proto chunk holding `sections`' block biomes, for a finished neighbour.
fn block_proto(
    pos: ChunkPos,
    dimension: &'static DimensionType,
    sections: &[Vec<u32>],
) -> ProtoChunk {
    let mut chunk = Chunk::empty_for(GameVersion::V26_4, pos, dimension, 0);
    for (index, values) in sections.iter().enumerate() {
        chunk.section_mut(index).unwrap().set_block_biomes(values);
    }
    ProtoChunk::new(chunk)
}

/// The sections of a dimension.
fn section_range(dimension: &'static DimensionType) -> std::ops::Range<i32> {
    let low = dimension.min_y.div_euclid(16);
    low..low + i32::try_from(dimension.section_count()).unwrap()
}

#[test]
fn block_biomes_match_the_official_26_4_server() {
    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        assert!(!OFFICIAL.is_empty());
        for (dimension, line) in OFFICIAL {
            let values: Vec<i64> = line.split(' ').map(|v| v.parse().unwrap()).collect();
            let seed = values[0];
            let at = |index: usize| i32::try_from(values[index]).unwrap();
            let pos = ChunkPos::new(at(1), at(2));
            let spec = match *dimension {
                "nether" => GeneratorSpec::nether(),
                _ => GeneratorSpec::overworld(),
            };
            let generator = NoiseChunkGenerator::new(seed, spec.unwrap()).unwrap();
            let kind = generator.dimension();
            let low = kind.min_y.div_euclid(16);
            let sections = low..low + i32::try_from(kind.section_count()).unwrap();
            let noise = |x: i32, y: i32, z: i32| {
                generator.stored_noise_biome(x, clamp_cell(y, &sections), z, kind)
            };

            let blocks = upscale_biomes(noise, seed, pos, sections.clone());

            let hashes: Vec<i64> = blocks.iter().map(|section| name_hash(section)).collect();
            assert_eq!(hashes, values[6..], "{dimension} {seed} {pos:?}");
            // The zoom on demand answers the same for every block inside the world.
            for (section, blocks) in sections.clone().zip(&blocks) {
                for (y, z, x) in (0..4096).map(|at| (at >> 8, (at >> 4) & 15, at & 15)) {
                    let (world_x, world_z) = (pos.x * 16 + x, pos.z * 16 + z);
                    let (cell_x, cell_y, cell_z) =
                        zoomed_cell(hashed_seed(seed), world_x, section * 16 + y, world_z);
                    let local = |v: i32| usize::try_from(v).unwrap();
                    let index = ContainerKind::BlockStates.index(local(x), local(y), local(z));
                    assert_eq!(blocks[index], noise(cell_x, cell_y, cell_z));
                }
            }
        }
    });
}

#[test]
fn finished_neighbours_answer_with_their_block_biomes() {
    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        assert!(!OFFICIAL_FINISHED.is_empty());
        for (dimension, line) in OFFICIAL_FINISHED {
            let values: Vec<i64> = line.split(' ').map(|v| v.parse().unwrap()).collect();
            let seed = values[0];
            let at = |index: usize| i32::try_from(values[index]).unwrap();
            let pos = ChunkPos::new(at(1), at(2));
            let spec = match *dimension {
                "nether" => GeneratorSpec::nether(),
                "end" => GeneratorSpec::end(),
                _ => GeneratorSpec::overworld(),
            };
            let generator = NoiseChunkGenerator::new(seed, spec.unwrap()).unwrap();
            let kind = generator.dimension();
            let low = kind.min_y.div_euclid(16);
            let sections = low..low + i32::try_from(kind.section_count()).unwrap();
            let noise = |x: i32, y: i32, z: i32| {
                generator.stored_noise_biome(x, clamp_cell(y, &sections), z, kind)
            };
            let finished: HashMap<ChunkPos, Vec<Vec<u32>>> = (-1..=1)
                .flat_map(|dx| (-1..=1).map(move |dz| ChunkPos::new(pos.x + dx, pos.z + dz)))
                .filter(|neighbour| *neighbour != pos)
                .map(|at| (at, upscale_biomes(noise, seed, at, sections.clone())))
                .collect();
            let block_biome = |block: BlockPos| {
                let chunk = &finished[&ChunkPos::new(block.x >> 4, block.z >> 4)];
                let local = |v: i32| usize::try_from(v & 15).unwrap();
                let section = usize::try_from((block.y >> 4) - sections.start).unwrap();
                chunk[section][ContainerKind::BlockStates.index(
                    local(block.x),
                    local(block.y),
                    local(block.z),
                )]
            };
            let is_own = |x: i32, z: i32| ChunkPos::new(x >> 2, z >> 2) == pos;
            let hashes = |biome_of: &dyn Fn(i32, i32, i32) -> u32| -> Vec<i64> {
                let blocks = upscale_biomes(biome_of, seed, pos, sections.clone());
                blocks.iter().map(|section| name_hash(section)).collect()
            };

            let actual = hashes(&|x, y, z| {
                if is_own(x, z) {
                    noise(x, y, z)
                } else {
                    block_biome(cell_block((x, y, z), &sections))
                }
            });
            assert_eq!(actual, values[4..], "{dimension} {seed} {pos:?}");
            // Limiting the cell first asks for block 316 in place of 319.
            let cell_first = hashes(&|x, y, z| {
                if is_own(x, z) {
                    noise(x, y, z)
                } else {
                    let y = clamp_cell(y, &sections);
                    block_biome(cell_block((x, y, z), &sections))
                }
            });
            assert_ne!(cell_first, actual, "{seed} {pos:?}");
        }
    });
}

/// Each kind of chunk limits a height outside the world in its own way.
#[test]
fn the_two_lookups_limit_the_height_differently() {
    let overworld = -4..20;
    assert_eq!(clamp_cell(-17, &overworld), -16);
    assert_eq!(clamp_cell(80, &overworld), 79);
    assert_eq!(
        cell_block((-1, -17, 2), &overworld),
        BlockPos::new(-4, -64, 8)
    );
    assert_eq!(
        cell_block((3, 79, 0), &overworld),
        BlockPos::new(12, 316, 0)
    );
    assert_eq!(
        cell_block((3, 80, 0), &overworld),
        BlockPos::new(12, 319, 0)
    );
}

/// The cells one below and one above the range are asked for as they are.
#[test]
fn the_margin_is_passed_on_unchanged() {
    let asked = std::cell::RefCell::new(std::collections::BTreeSet::new());
    let by_height = |_: i32, y: i32, _: i32| {
        asked.borrow_mut().insert(y);
        7
    };
    let sections = upscale_biomes(by_height, 7, ChunkPos::new(-3, 5), 0..1);
    assert_eq!(sections, [vec![7; 4096]]);
    assert_eq!(
        asked.into_inner().into_iter().collect::<Vec<_>>(),
        [-1, 0, 1, 2, 3, 4]
    );
    assert!(upscale_biomes(|_, _, _| 7, 7, ChunkPos::new(0, 0), 2..2).is_empty());
}

/// The nine official cases through the real pipeline: a generated 26.4 chunk's sections hold
/// the upscaled block biomes, and its noise neighbours were never built.
#[test]
fn the_pipeline_upscales_to_the_official_26_4_block_biomes() {
    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        for (dimension, line) in OFFICIAL {
            let values: Vec<i64> = line.split(' ').map(|v| v.parse().unwrap()).collect();
            let seed = values[0];
            let at = |index: usize| i32::try_from(values[index]).unwrap();
            let pos = ChunkPos::new(at(1), at(2));
            let spec = match *dimension {
                "nether" => GeneratorSpec::nether(),
                _ => GeneratorSpec::overworld(),
            };
            let generator = NoiseChunkGenerator::new(seed, spec.unwrap()).unwrap();
            let chunks = generator.decorate_around(pos, generator.dimension(), None, "", None);
            assert_eq!(
                section_hashes(&chunks[&pos].chunk),
                values[6..],
                "{dimension} {seed} {pos:?}"
            );
        }
    });
}

/// The six official cases through the real pipeline: preloaded finished neighbours answer
/// with their block at the cell's corner, above the world with block 319.
#[test]
fn the_pipeline_answers_finished_neighbours_with_their_blocks() {
    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        for (dimension, line) in OFFICIAL_FINISHED {
            let values: Vec<i64> = line.split(' ').map(|v| v.parse().unwrap()).collect();
            let seed = values[0];
            let at = |index: usize| i32::try_from(values[index]).unwrap();
            let pos = ChunkPos::new(at(1), at(2));
            let spec = match *dimension {
                "nether" => GeneratorSpec::nether(),
                "end" => GeneratorSpec::end(),
                _ => GeneratorSpec::overworld(),
            };
            let generator = NoiseChunkGenerator::new(seed, spec.unwrap()).unwrap();
            let kind = generator.dimension();
            let sections = section_range(kind);
            let noise = |x: i32, y: i32, z: i32| {
                generator.stored_noise_biome(x, clamp_cell(y, &sections), z, kind)
            };
            let finished: Vec<ProtoChunk> = (-1..=1)
                .flat_map(|dx| (-1..=1).map(move |dz| ChunkPos::new(pos.x + dx, pos.z + dz)))
                .filter(|neighbour| *neighbour != pos)
                .map(|at| block_proto(at, kind, &upscale_biomes(noise, seed, at, sections.clone())))
                .collect();
            let generator = generator.with_finished_chunks(finished);
            let chunks = generator.decorate_around(pos, kind, None, "", None);
            assert_eq!(
                section_hashes(&chunks[&pos].chunk),
                values[4..],
                "{dimension} {seed} {pos:?}"
            );
        }
    });
}

/// The finished-neighbour rule is the same in the nether and the end (no official hashes
/// there): the pipeline must give exactly what [`upscale_biomes`] gives for the same rule.
#[test]
fn finished_neighbours_work_in_the_nether_and_the_end() {
    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        for spec in [GeneratorSpec::nether(), GeneratorSpec::end()] {
            let seed = 42;
            let pos = ChunkPos::new(-3, 7);
            let generator = NoiseChunkGenerator::new(seed, spec.unwrap()).unwrap();
            let kind = generator.dimension();
            let sections = section_range(kind);
            let noise = |x: i32, y: i32, z: i32| {
                generator.stored_noise_biome(x, clamp_cell(y, &sections), z, kind)
            };
            let mut finished = HashMap::new();
            for dx in -1..=1 {
                for dz in -1..=1 {
                    let at = ChunkPos::new(pos.x + dx, pos.z + dz);
                    if at != pos {
                        finished.insert(at, upscale_biomes(noise, seed, at, sections.clone()));
                    }
                }
            }
            let expected = upscale_biomes(
                |x: i32, y: i32, z: i32| {
                    let at = ChunkPos::new(x >> 2, z >> 2);
                    match finished.get(&at) {
                        Some(neighbour) => {
                            let block = cell_block((x, y, z), &sections);
                            let section = usize::try_from((block.y >> 4) - sections.start).unwrap();
                            neighbour[section][ContainerKind::BlockStates.index(
                                usize::try_from(block.x & 15).unwrap(),
                                usize::try_from(block.y & 15).unwrap(),
                                usize::try_from(block.z & 15).unwrap(),
                            )]
                        }
                        None => noise(x, y, z),
                    }
                },
                seed,
                pos,
                sections.clone(),
            );
            let protos = finished
                .iter()
                .map(|(at, values)| block_proto(*at, kind, values))
                .collect::<Vec<_>>();
            let generator = generator.with_finished_chunks(protos);
            let chunks = generator.decorate_around(pos, kind, None, "", None);
            let actual: Vec<Vec<u32>> = chunks[&pos]
                .chunk
                .sections()
                .iter()
                .map(|section| (0..4096).map(|at| section.biomes().get(at)).collect())
                .collect();
            assert_eq!(actual, expected, "{}", kind.name);
        }
    });
}

/// The section containers the pipeline writes now pack each section directly; they must be
/// byte-identical (palette, packed storage and disk form) to the containers the old
/// cell-by-cell writes produced from the same values, on generated chunks.
#[test]
fn generated_chunks_keep_the_section_bytes_of_the_cell_by_cell_writes() {
    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        let cases = [
            (
                1_234_567_890,
                GeneratorSpec::overworld(),
                ChunkPos::new(10, -20),
            ),
            (-77, GeneratorSpec::overworld(), ChunkPos::new(-12, 3)),
            (42, GeneratorSpec::nether(), ChunkPos::new(13, -15)),
            (42, GeneratorSpec::end(), ChunkPos::new(52, 48)),
            (7, GeneratorSpec::overworld(), ChunkPos::new(0, 0)),
            (99, GeneratorSpec::nether(), ChunkPos::new(-4, -4)),
        ];
        for (seed, spec, pos) in cases {
            let generator = NoiseChunkGenerator::new(seed, spec.unwrap()).unwrap();
            let dimension = generator.dimension();
            let chunks = generator.decorate_around(pos, dimension, None, "", None);
            for (section_index, section) in chunks[&pos].chunk.sections().iter().enumerate() {
                let values: Vec<u32> = (0..4096).map(|at| section.biomes().get(at)).collect();
                // The old write path: a filled container, set cell by cell in index order.
                let mut old = PalettedContainer::filled(ContainerKind::BlockBiomes, values[0]);
                for (index, &value) in values.iter().enumerate() {
                    old.set(index, value);
                }
                let written = section.biomes();
                assert_eq!(
                    written.palette(),
                    old.palette(),
                    "palette seed {seed} {pos:?} section {section_index}"
                );
                assert_eq!(
                    written.storage().bits(),
                    old.storage().bits(),
                    "bits seed {seed} {pos:?} section {section_index}"
                );
                assert_eq!(
                    written.storage().words(),
                    old.storage().words(),
                    "storage seed {seed} {pos:?} section {section_index}"
                );
                assert_eq!(
                    written.to_disk(),
                    old.to_disk(),
                    "disk seed {seed} {pos:?} section {section_index}"
                );
                assert_eq!(
                    written, &old,
                    "container seed {seed} {pos:?} section {section_index}"
                );
            }
        }
    });
}

/// The block biomes of a generated chunk, section by section in container index order.
fn generated_block_biomes(chunk: &Chunk) -> Vec<Vec<u32>> {
    chunk
        .sections()
        .iter()
        .map(|section| (0..4096).map(|at| section.biomes().get(at)).collect())
        .collect()
}

/// The per-cell lookup path asked one cell at a time: every margin cell asked of
/// `stored_noise_biome` (which fills and caches whole chunk cell arrays on first ask),
/// in the upscale scan's own order.
fn oracle_block_biomes(
    generator: &NoiseChunkGenerator,
    seed: i64,
    pos: ChunkPos,
    sections: &std::ops::Range<i32>,
) -> Vec<Vec<u32>> {
    let kind = generator.dimension();
    upscale_biomes(
        |x, y, z| generator.stored_noise_biome(x, clamp_cell(y, sections), z, kind),
        seed,
        pos,
        sections.clone(),
    )
}

/// A generated chunk's block biomes do not depend on neighbour fill order or cache
/// state: the pipeline chunk agrees with the per-cell lookup path on every block
/// biome of whole chunks, overworld, nether and the end (main island and outer islands),
/// several seeds, negative coordinates, neighbours cached, uncached, or generated first
/// in the reverse order, and readable neighbours answered from their blocks.
#[test]
fn whole_chunk_block_biomes_do_not_depend_on_fill_order_or_cache() {
    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        let cases: [(i64, &str, ChunkPos, bool); 8] = [
            (1_234_567_890, "overworld", ChunkPos::new(10, -20), false),
            (-77, "overworld", ChunkPos::new(-12, -20), true),
            (7, "overworld", ChunkPos::new(-1, -1), false),
            (42, "nether", ChunkPos::new(13, -15), false),
            (99, "nether", ChunkPos::new(-4, -4), true),
            (42, "end", ChunkPos::new(0, 0), false),
            (42, "end", ChunkPos::new(100, 100), true),
            (42, "end", ChunkPos::new(-43, -48), false),
        ];
        for (seed, dimension, pos, neighbours_first) in cases {
            let spec = match dimension {
                "nether" => GeneratorSpec::nether(),
                "end" => GeneratorSpec::end(),
                _ => GeneratorSpec::overworld(),
            }
            .unwrap();

            // The pipeline chunk, generated centre-first or neighbours-first.
            let generator = NoiseChunkGenerator::new(seed, spec.clone()).unwrap();
            let kind = generator.dimension();
            let sections = section_range(kind);
            if neighbours_first {
                for dz in (-1..=1).rev() {
                    for dx in (-1..=1).rev() {
                        let at = ChunkPos::new(pos.x + dx, pos.z + dz);
                        if at != pos {
                            generator.terrain_chunk(at, kind);
                        }
                    }
                }
            }
            let actual = generated_block_biomes(&generator.terrain_chunk(pos, kind));

            // Oracle, nothing cached: the scan fills each chunk on first ask.
            let oracle = NoiseChunkGenerator::new(seed, spec.clone()).unwrap();
            assert_eq!(
                actual,
                oracle_block_biomes(&oracle, seed, pos, &sections),
                "uncached {dimension} seed {seed} {pos:?}"
            );

            // Oracle, every neighbour chunk already cached, filled in reverse order.
            let oracle = NoiseChunkGenerator::new(seed, spec.clone()).unwrap();
            for dz in (-1..=1).rev() {
                for dx in (-1..=1).rev() {
                    let at = ChunkPos::new(pos.x + dx, pos.z + dz);
                    oracle.stored_noise_biome(at.x * 4, sections.start * 4, at.z * 4, kind);
                }
            }
            assert_eq!(
                actual,
                oracle_block_biomes(&oracle, seed, pos, &sections),
                "cached {dimension} seed {seed} {pos:?}"
            );
        }

        // Finished neighbours: the pipeline answers their cells from their blocks; the
        // oracle closure does the same one cell at a time.
        let seed = 42;
        let pos = ChunkPos::new(52, 48);
        let spec = GeneratorSpec::end().unwrap();
        let oracle = NoiseChunkGenerator::new(seed, spec.clone()).unwrap();
        let kind = oracle.dimension();
        let sections = section_range(kind);
        let finished: HashMap<ChunkPos, Vec<Vec<u32>>> = (-1..=1)
            .flat_map(|dx| (-1..=1).map(move |dz| ChunkPos::new(pos.x + dx, pos.z + dz)))
            .filter(|neighbour| *neighbour != pos)
            .map(|at| (at, oracle_block_biomes(&oracle, seed, at, &sections)))
            .collect();
        let expected = upscale_biomes(
            |x, y, z| {
                let at = ChunkPos::new(x >> 2, z >> 2);
                match finished.get(&at) {
                    Some(neighbour) => {
                        let block = cell_block((x, y, z), &sections);
                        let section = usize::try_from((block.y >> 4) - sections.start).unwrap();
                        neighbour[section][ContainerKind::BlockStates.index(
                            usize::try_from(block.x & 15).unwrap(),
                            usize::try_from(block.y & 15).unwrap(),
                            usize::try_from(block.z & 15).unwrap(),
                        )]
                    }
                    None => oracle.stored_noise_biome(x, clamp_cell(y, &sections), z, kind),
                }
            },
            seed,
            pos,
            sections.clone(),
        );
        let protos = finished
            .iter()
            .map(|(at, values)| block_proto(*at, kind, values))
            .collect::<Vec<_>>();
        let generator = NoiseChunkGenerator::new(seed, spec)
            .unwrap()
            .with_finished_chunks(protos);
        assert_eq!(
            generated_block_biomes(&generator.terrain_chunk(pos, kind)),
            expected,
            "finished end neighbours seed {seed} {pos:?}"
        );
    });
}

/// In 26.3 the upscale does not run; the stored noise cells of a generated chunk are the
/// oracle's filled cells, cached or not.
#[test]
fn stored_cells_match_the_per_cell_lookup_in_26_3() {
    game_data::with_version(GameVersion::V26_3, || {
        plank_mojang::testing::install_templates().unwrap();
        let cases: [(i64, &str, ChunkPos); 3] = [
            (-77, "overworld", ChunkPos::new(-3, 7)),
            (42, "nether", ChunkPos::new(2, -9)),
            (42, "end", ChunkPos::new(100, 100)),
        ];
        for (seed, dimension, pos) in cases {
            let spec = match dimension {
                "nether" => GeneratorSpec::nether(),
                "end" => GeneratorSpec::end(),
                _ => GeneratorSpec::overworld(),
            }
            .unwrap();
            let generator = NoiseChunkGenerator::new(seed, spec.clone()).unwrap();
            let kind = generator.dimension();
            let chunk = generator.terrain_chunk(pos, kind);
            let oracle = NoiseChunkGenerator::new(seed, spec).unwrap();
            // Cache the chunk under test first on the oracle, in reverse cell order.
            for section_y in (chunk.min_section_y()
                ..chunk.min_section_y() + i32::try_from(chunk.sections().len()).unwrap())
                .rev()
            {
                for x in (0..4).rev() {
                    for z in (0..4).rev() {
                        oracle.stored_noise_biome(
                            pos.x * 4 + x,
                            section_y * 4,
                            pos.z * 4 + z,
                            kind,
                        );
                    }
                }
            }
            for (section_index, section) in chunk.sections().iter().enumerate() {
                let quart_y = (chunk.min_section_y() + i32::try_from(section_index).unwrap()) * 4;
                for x in 0..4 {
                    for y in 0..4 {
                        for z in 0..4 {
                            let at = ContainerKind::Biomes.index(
                                usize::try_from(x).unwrap(),
                                usize::try_from(y).unwrap(),
                                usize::try_from(z).unwrap(),
                            );
                            assert_eq!(
                                section.biomes().get(at),
                                oracle.stored_noise_biome(
                                    pos.x * 4 + x,
                                    quart_y + y,
                                    pos.z * 4 + z,
                                    kind,
                                ),
                                "{dimension} seed {seed} section {section_index} cell {x},{y},{z}"
                            );
                        }
                    }
                }
            }
        }
    });
}
