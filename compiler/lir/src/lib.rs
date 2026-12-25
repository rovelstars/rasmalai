#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

#[cfg(test)]
pub(crate) mod test_support;

pub mod accum;
pub mod arc_opt;
pub mod asm_table;
pub mod bce;
pub mod codegen_hash;
pub mod dump;
pub mod escape;
pub mod instr;
pub mod licm;
pub mod loopdep;
pub mod lower;
pub mod opt;
pub mod parallel;
pub mod perflint;
pub mod reach;
pub mod sroa;
pub mod tco;
pub mod temp_sweep;
pub mod verify;
