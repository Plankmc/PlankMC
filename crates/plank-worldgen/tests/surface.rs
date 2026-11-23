//! M12 layer-5 contracts for 26.3 material rules, surfaces and carvers.

use plank_data::worldgen::{MATERIAL_CONDITIONS, MATERIAL_RULES};
use plank_worldgen::material::MaterialCompiler;

#[test]
fn every_vanilla_material_rule_and_condition_compiles() {
    let mut compiler = MaterialCompiler::new(1_234_567);
    assert_eq!(MATERIAL_RULES.len(), 42);
    assert_eq!(MATERIAL_CONDITIONS.len(), 8);

    for (id, _) in MATERIAL_CONDITIONS {
        compiler
            .compile_condition(id)
            .unwrap_or_else(|error| panic!("{id}: {error}"));
    }
    for (id, _) in MATERIAL_RULES {
        compiler
            .compile_rule(id)
            .unwrap_or_else(|error| panic!("{id}: {error}"));
    }
}
