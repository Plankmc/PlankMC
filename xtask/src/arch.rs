//! `cargo xtask check-arch`: enforce the hexagonal dependency rules (see docs/architecture.md).
//!
//! Every workspace crate must be assigned a layer below. Only normal and build dependencies are
//! checked; dev-dependencies (tests) may use anything.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use cargo_metadata::{DependencyKind, MetadataCommand};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Layer {
    Foundation,
    Contract,
    Domain,
    Ports,
    App,
    Adapter,
    Root,
    Tooling,
}

fn layer_of(name: &str) -> Option<Layer> {
    Some(match name {
        "plank-types" | "plank-nbt" | "plank-data" | "plank-macros" | "plank-brigadier" => {
            Layer::Foundation
        }
        "plank-protocol" => Layer::Contract,
        "plank-world" | "plank-game" | "plank-items" => Layer::Domain,
        "plank-ports" => Layer::Ports,
        "plank-app" => Layer::App,
        "plank-net" | "plank-config" | "plank-worldgen" | "plank-anvil" | "plank-auth"
        | "plank-userfiles" | "plank-mojang" => Layer::Adapter,
        "plank-server" => Layer::Root,
        "plank-testkit" | "plank-worldlab" | "xtask" => Layer::Tooling,
        _ => return None,
    })
}

/// Which internal layers a crate of layer `from` may depend on.
fn allowed(from: Layer, to: Layer) -> bool {
    use Layer::{Adapter, App, Contract, Domain, Foundation, Ports, Root, Tooling};
    match from {
        Foundation | Contract => to == Foundation,
        Domain => matches!(to, Foundation | Domain),
        Ports => matches!(to, Foundation | Contract | Domain),
        App => matches!(to, Foundation | Contract | Domain | Ports),
        // Adapters never depend on the application core or on each other.
        Adapter => matches!(to, Foundation | Contract | Domain | Ports),
        Root | Tooling => true,
    }
}

/// External crates that must stay out of the synchronous core (async runtime lives in adapters).
const CORE_FORBIDDEN: &[&str] = &["tokio", "tokio-util", "reqwest", "hyper"];

pub fn run() -> Result<()> {
    let metadata = MetadataCommand::new().no_deps().exec()?;
    let mut violations = Vec::new();
    let mut layers = BTreeMap::new();

    for package in metadata.workspace_packages() {
        let Some(layer) = layer_of(&package.name) else {
            violations.push(format!(
                "`{}` has no layer assigned in xtask/src/arch.rs",
                package.name
            ));
            continue;
        };
        layers.insert(package.name.to_string(), layer);

        for dep in &package.dependencies {
            if dep.kind == DependencyKind::Development {
                continue;
            }
            if let Some(dep_layer) = layer_of(&dep.name) {
                if !allowed(layer, dep_layer) {
                    violations.push(format!(
                        "`{}` ({layer:?}) must not depend on `{}` ({dep_layer:?})",
                        package.name, dep.name
                    ));
                }
            } else if matches!(
                layer,
                Layer::Foundation | Layer::Contract | Layer::Domain | Layer::Ports | Layer::App
            ) && CORE_FORBIDDEN.contains(&dep.name.as_str())
            {
                violations.push(format!(
                    "`{}` ({layer:?}) must stay runtime-agnostic but depends on `{}`",
                    package.name, dep.name
                ));
            }
        }
    }

    if violations.is_empty() {
        println!("Architecture OK ({} crates):", layers.len());
        for (name, layer) in &layers {
            println!("  {layer:<10?} {name}");
        }
        Ok(())
    } else {
        for v in &violations {
            eprintln!("error: {v}");
        }
        bail!("{} architecture violation(s)", violations.len())
    }
}
