// Reuses the shared Windows 8 MiB stack reserve and TDLib DLL copy build script.

include!("../tgtrunk-cli/build.rs");
// Track the shared build script directly for Cargo rebuild invalidation.
