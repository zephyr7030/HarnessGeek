use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

const KEY: &str = "key.pk8";
const CERTIFICATE: &str = "cert.der";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--help" {
        println!(
            "Usage: apk-keygen\nPrint the default APK signing key and certificate paths, generating them once."
        );
        return ExitCode::SUCCESS;
    }
    if !args.is_empty() {
        eprintln!("apk-keygen: the only option is --help");
        return ExitCode::FAILURE;
    }
    match module_keys().and_then(|root| signing_pair(&root)) {
        Ok(pair) => {
            println!("{}", pair.join(KEY).display());
            println!("{}", pair.join(CERTIFICATE).display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("apk-keygen: {error}");
            ExitCode::FAILURE
        }
    }
}

fn module_keys() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let executable = std::env::current_exe()?.canonicalize()?;
    let module = executable
        .ancestors()
        .nth(3)
        .ok_or("module directory is missing")?;
    let module_id = module
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("apk-keygen is outside a HarnessGeek module")?;
    if executable != module.join("tools/bin/apk-keygen") {
        return Err("apk-keygen is outside the module's fixed tools path".into());
    }
    let keys = persistence::create_apk_signing_directory(module_id)?;
    if !fs::symlink_metadata(&keys)?.is_dir() {
        return Err("the key directory must be a regular directory".into());
    }
    Ok(keys)
}

fn signing_pair(keys: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let pair = keys.join("default");
    if complete_pair(&pair)? {
        return Ok(pair);
    }
    let staged = keys.join(format!(".apk-keygen-{}", uuid::Uuid::new_v4().simple()));
    let builder = DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    builder.create(&staged)?;
    let result = (|| {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(Vec::new())?;
        private_file(&staged.join(KEY), &signing_key.serialize_der())?;
        private_file(&staged.join(CERTIFICATE), cert.der())?;
        #[cfg(unix)]
        fs::File::open(&staged)?.sync_all()?;
        match fs::rename(&staged, &pair) {
            Ok(()) => {}
            Err(error) if complete_pair(&pair)? => {
                fs::remove_dir_all(&staged).map_err(|_| error)?;
            }
            Err(error) => return Err(error.into()),
        }
        #[cfg(unix)]
        fs::File::open(keys)?.sync_all()?;
        Ok::<_, Box<dyn std::error::Error>>(pair)
    })();
    if result.is_err() && staged.exists() {
        fs::remove_dir_all(staged)?;
    }
    result
}

fn complete_pair(pair: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(pair) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Ok(metadata) if metadata.is_dir() => {
            if [KEY, CERTIFICATE].into_iter().all(|name| {
                fs::symlink_metadata(pair.join(name))
                    .is_ok_and(|meta| meta.is_file() && meta.len() != 0)
            }) {
                Ok(true)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the signing key pair is incomplete",
                ))
            }
        }
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid signing pair directory",
        )),
        Err(error) => Err(error),
    }
}

fn private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}
