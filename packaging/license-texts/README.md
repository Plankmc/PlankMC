# Reviewed licence texts

`cargo xtask dist` packs the licence files of every crate linked into `plank`. A crate that
ships none makes the command fail. After checking the crate's declared licence, add its text
here as `<name>-<version>.txt`; no crate needs one at present. A text here is also added to what a
crate ships, when that is incomplete.
