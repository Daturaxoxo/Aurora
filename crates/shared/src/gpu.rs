// The NVIDIA and AMD drivers look these exports up by name in the executable to pick the
// dedicated GPU on hybrid systems. The build scripts of the GUI crates export them.
#![allow(non_upper_case_globals)]

#[used]
#[unsafe(no_mangle)]
pub static NvOptimusEnablement: u32 = 1;

#[used]
#[unsafe(no_mangle)]
pub static AmdPowerXpressRequestHighPerformance: u32 = 1;
