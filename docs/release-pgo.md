# Release builds with a training profile (PGO)

Profile-guided optimisation lets the compiler build the program again with the counts of a
training run. It is an option of the release build and is off: `cargo xtask dist` without
`--pgo-profile` builds the archive with the same compiler flags in the same build directory as
before, and the release workflow does not use it.

## Two steps

```sh
rustup component add llvm-tools          # once: llvm-profdata
cargo xtask pgo-train                    # writes target/pgo/plank.profdata and .profdata.json
cargo xtask dist --pgo-profile target/pgo/plank.profdata
```

`LLVM_PROFDATA` names another `llvm-profdata` if the component cannot be installed; it has to be
of the same LLVM version as the compiler. On a 6-vCPU cloud VM `pgo-train` took 23 minutes (the
counting build 6, the world lab 2, the rest training) and the final build 6 more. The profile is
about 19 MB (4 MB compressed).

`pgo-train` builds the program with counters and runs it, for 26.4.1 and then for 26.3: a first
start, chunk generation for a joining client, the hopper, observer, TNT and farm loads, a world
with about 1,400 mobs of 24 kinds, 10 and then 50 walking players, and a restart of that world
with a save. It uses the world lab (`plank-worldlab`), its own seeds, worlds and farm, and no
file of Mojang's from the repository: the program downloads the server jar as at any first
start. **It accepts the Minecraft EULA for the folders under `target/pgo`.** A step that fails,
a program that does not stop by itself, or too few players or mobs ends the run with an error,
so a profile is never made from part of the work. It runs only on Linux.

`dist --pgo-profile` refuses:

| Case | Why |
| --- | --- |
| no profile file, or no `.json` next to it | nothing to build from, or nothing to check it with |
| the file is not the one the `.json` names (SHA-256) | the file was changed or mixed up |
| another compiler (`rustc -vV` differs) | the counts are tied to the compiler's output |
| another target | symbol names and code differ |
| more than 1 in 100 of the profile's functions without a matching record | the sources moved on: a function without counts is treated as never run and optimised for size |

The last check needs the build, so it fails after compiling and before the archive is written.
It guards against a wrong profile, not against every loss of speed. Measured: a profile of the
same sources leaves no function without a record; the same profile on sources a few speed
changes older (v1.0.0) leaves 117 of 53,156 (0.2 %), which passes although some of them are
among the busiest of the tick; a test build with other build settings left about 12 %. So make a
new profile for every release rather than rely on the limit.

Two builds with one profile, from two checkouts in different folders, gave the same program and
the same archive, byte for byte.

The build prints the SHA-256 of the profile, and `README.txt` in the archive says that the
program is a PGO build, with that SHA-256 and the commit the training was made from. The
archive keeps its usual name. The same sources, compiler and profile give the same program.

## Keeping the profile or making a new one

Neither is decided. No profile is committed to the repository.

| | A profile kept as an input of the release | A new profile for every release |
| --- | --- | --- |
| Rebuilding a release | gives the same program, as long as the profile is kept next to the release | only with the published profile: two training runs give different counts (they depend on timing and threads) |
| Fit to the sources | gets worse with every change; the check refuses it after enough of them, and functions changed below the limit lose their gain without a message beyond the count | always fits |
| Cost of a release | one final build | instrumented build, training and final build, and the download of the server jar on the build machine |
| Where it lives | a release asset or another store outside the repository (about 4 MB compressed) | made in the release job; publish it with the archive to keep the build repeatable |

## What the release workflow would need

Nothing is changed in `.github/workflows/release.yml`. To publish a PGO build for Linux, its
Linux job would have to:

1. add the toolchain component: `rustup component add llvm-tools`;
2. run `cargo xtask pgo-train` (or fetch a kept profile and its `.json`);
3. pass `--pgo-profile target/pgo/plank.profdata` to `cargo xtask dist`;
4. upload the profile and its `.json` with the archive.

The job would then compile the program twice and the world lab once, and train in between. How
long that takes on the hosted runners has not been measured. The Windows job stays as it is.

## Windows

A Linux profile must not be used for the Windows program, and the check of the target refuses
it. A Windows PGO build would need:

- `llvm-profdata.exe`: the `llvm-tools` component of the MSVC toolchain has it under
  `lib\rustlib\x86_64-pc-windows-msvc\bin`;
- a training run on Windows. `pgo-train` refuses there today, because the world lab's `load` and
  `bench run` commands read `/proc` for the process's CPU time and memory; those readings would
  need a Windows form (or become optional);
- the same flags in the training build as in the release build (static C runtime, the MSVC
  linker's `/PDBALTPATH`). The build command already passes them to both; whether the
  instrumented program builds and runs with them has not been tried;
- its own names: the counts are stored per symbol name, which differs between the targets.

Not known: the time it takes, the gain on Windows, and whether the MSVC linker keeps the counter
sections as needed. Nothing here was run on Windows.
