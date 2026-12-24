use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage: cognyx-boot-builder <kernel-elf-path> <output-dir>");
        std::process::exit(1);
    }

    let kernel_path = PathBuf::from(&args[1]);
    let out_dir = PathBuf::from(&args[2]);

    if !kernel_path.exists() {
        eprintln!("Kernel binary not found: {}", kernel_path.display());
        std::process::exit(1);
    }
    fs::create_dir_all(&out_dir).expect("failed to create output directory");

    let bios_path = out_dir.join("cognyx-os-bios.img");
    let uefi_path = out_dir.join("cognyx-os-uefi.img");

    println!("Building BIOS disk image -> {}", bios_path.display());
    bootloader::BiosBoot::new(&kernel_path)
        .create_disk_image(&bios_path)
        .expect("failed to create BIOS disk image");

    println!("Building UEFI disk image -> {}", uefi_path.display());
    bootloader::UefiBoot::new(&kernel_path)
        .create_disk_image(&uefi_path)
        .expect("failed to create UEFI disk image");

    let bios_size = fs::metadata(&bios_path).map(|m| m.len()).unwrap_or(0);
    let uefi_size = fs::metadata(&uefi_path).map(|m| m.len()).unwrap_or(0);
    println!("Done!");
    println!("  BIOS image: {} ({} bytes)", bios_path.display(), bios_size);
    println!("  UEFI image: {} ({} bytes)", uefi_path.display(), uefi_size);
}
