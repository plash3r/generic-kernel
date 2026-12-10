use kernel_core::{
    block::{BlockDevice, BlockError, SECTOR_SIZE},
    genericfs::GenericFs,
    initramfs::{create_system_directories, unpack},
    vfs::Vfs,
};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
};

struct Image {
    file: Arc<Mutex<File>>,
    sectors: u64,
}

impl Image {
    fn at_sector<T>(
        &self,
        sector: u64,
        operation: impl FnOnce(&mut File) -> std::io::Result<T>,
    ) -> Result<T, BlockError> {
        if sector >= self.sectors {
            return Err(BlockError::OutOfRange);
        }
        let mut file = self.file.lock().map_err(|_| BlockError::Io)?;
        file.seek(SeekFrom::Start(sector * SECTOR_SIZE as u64))
            .map_err(|_| BlockError::Io)?;
        operation(&mut file).map_err(|_| BlockError::Io)
    }
}

impl BlockDevice for Image {
    fn sector_count(&self) -> u64 {
        self.sectors
    }

    fn read_sector(&self, sector: u64, buffer: &mut [u8; SECTOR_SIZE]) -> Result<(), BlockError> {
        self.at_sector(sector, |file| file.read_exact(buffer))
    }

    fn write_sector(&self, sector: u64, buffer: &[u8; SECTOR_SIZE]) -> Result<(), BlockError> {
        self.at_sector(sector, |file| file.write_all(buffer))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let path =
        PathBuf::from(args.next().ok_or(
            "usage: mkfs.genericfs IMAGE (--size-bytes BYTES | --force) [--smoke-fixture | --initramfs GIR]",
        )?);
    let mut size = None;
    let mut force = false;
    let mut smoke_fixture = false;
    let mut initramfs = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--size-bytes") if size.is_none() => {
                size = Some(
                    args.next()
                        .and_then(|value| value.into_string().ok())
                        .ok_or("missing image size in bytes")?
                        .parse::<u64>()?,
                );
            }
            Some("--force") if !force => force = true,
            Some("--smoke-fixture") if !smoke_fixture => smoke_fixture = true,
            Some("--initramfs") if initramfs.is_none() => {
                initramfs = Some(PathBuf::from(args.next().ok_or("missing initramfs path")?));
            }
            _ => return Err(format!("invalid option: {}", arg.to_string_lossy()).into()),
        }
    }

    if initramfs.is_some() && (force || smoke_fixture) {
        return Err("--initramfs requires a new image and conflicts with --smoke-fixture".into());
    }
    let archive = initramfs.map(fs::read).transpose()?;

    let (file, sectors) = match (force, size) {
        (false, Some(bytes)) => {
            let sectors = image_sectors(bytes)?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)?;
            file.set_len(bytes)?;
            (file, sectors)
        }
        (true, None) => {
            if !fs::symlink_metadata(&path)?.is_file() {
                return Err("image must be a regular file".into());
            }
            let file = OpenOptions::new().read(true).write(true).open(&path)?;
            let metadata = file.metadata()?;
            if !metadata.is_file() {
                return Err("image must be a regular file".into());
            }
            let sectors = image_sectors(metadata.len())?;
            (file, sectors)
        }
        _ => return Err("use --size-bytes for a new file or --force for an existing image".into()),
    };

    let file = Arc::new(Mutex::new(file));
    let fs = GenericFs::format(Box::new(Image {
        file: Arc::clone(&file),
        sectors,
    }))
    .map_err(|error| error.to_string())?;
    let mut vfs = Vfs::new(Box::new(fs));
    if let Some(archive) = archive {
        create_system_directories(&mut vfs).map_err(|error| error.to_string())?;
        unpack(&archive, &mut vfs).map_err(|error| error.to_string())?;
    }
    if smoke_fixture {
        let path = "/.generic-smoke-fixture";
        vfs.create_file(path).map_err(|error| error.to_string())?;
        vfs.write(path, 0, b"generic-storage-smoke-v1")
            .map_err(|error| error.to_string())?;
    }
    file.lock()
        .map_err(|_| "image lock is poisoned")?
        .sync_all()?;
    println!(
        "formatted {} as GenericFS v{} ({} sectors)",
        path.display(),
        kernel_core::genericfs::VERSION,
        sectors
    );
    Ok(())
}

fn image_sectors(bytes: u64) -> Result<u64, Box<dyn std::error::Error>> {
    if bytes % SECTOR_SIZE as u64 != 0 {
        return Err("image size must be a multiple of 512 bytes".into());
    }
    let sectors = bytes / SECTOR_SIZE as u64;
    GenericFs::check_size(sectors).map_err(|error| error.to_string())?;
    Ok(sectors)
}
