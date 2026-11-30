//! Release packaging, through shipfitter.
//!
//! - `cargo xtask package` builds Tidality in release mode and puts what a release
//!   publishes into `target/dist`, named as the updater (ship-shape) looks for them:
//!   - Windows: `tidality.zip` (portable) and `tidality_setup.exe` (Inno Setup).
//!   - macOS: `tidality.dmg`, signed and notarized when the Apple secrets are set.
//!
//!   Each gets a `.minisig` beside it when `MINISIGN_KEY` and `MINISIGN_PASSWORD` are set;
//!   the app only installs updates whose signature checks out against its public key.
//! - `cargo xtask keygen <folder>` makes that key pair: the secret key and its password go
//!   into the folder (never into the repository), and the public key is printed for
//!   `app/src/updates.rs`.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use shipfitter::{
    Result,
    package::{cargo_build_release, crate_version},
    sign::Minisign,
};

const USAGE: &str = "Usage: cargo xtask package | cargo xtask keygen <folder>";

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["package"] => package(),
        ["keygen", folder] => keygen(Path::new(folder)),
        _ => Err(USAGE.into()),
    }
}

fn root() -> Result<PathBuf> {
    Ok(Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("xtask has no parent folder")?.to_path_buf())
}

fn package() -> Result<()> {
    let root = root()?;
    cargo_build_release(&root, &["tidality"])?;
    let version = crate_version(&root, "tidality")?;
    let release = root.join("target/release");
    let dist = root.join("target/dist");
    let _ = fs::remove_dir_all(&dist);
    fs::create_dir_all(&dist)?;
    // Before building anything big, so a misnamed secret fails at once.
    let signer = Minisign::from_env()?;
    let outputs = platform::package(&root, &release, &dist, &version)?;
    for output in &outputs {
        match &signer {
            Some(signer) => println!("Signed {}", signer.sign(output)?.display()),
            None => println!("MINISIGN_KEY isn't set: {} has no signature, so no update will install it.", output.display()),
        }
        println!("Packaged {}", output.display());
    }
    Ok(())
}

/// Writes an encrypted minisign key pair's secret half and its password into `folder`.
fn keygen(folder: &Path) -> Result<()> {
    let key_path = folder.join("minisign.key");
    let password_path = folder.join("minisign.password");
    if key_path.exists() || password_path.exists() {
        return Err(format!("{} already holds a key; not replacing it", folder.display()).into());
    }
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    let password: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let pair = minisign::KeyPair::generate_encrypted_keypair(Some(password.clone()))?;
    let secret = pair.sk.to_box(Some("Tidality update signing key"))?.into_string();
    let public = pair.pk.to_box()?.into_string();
    // The signer must be able to use it, exactly as CI will.
    Minisign::new(&secret, Some(&password))?;
    fs::create_dir_all(folder)?;
    fs::write(&key_path, &secret)?;
    fs::write(&password_path, &password)?;
    fs::write(folder.join("minisign.pub"), &public)?;
    println!("Secret key: {}", key_path.display());
    println!("Its password: {}", password_path.display());
    println!("Public key for app/src/updates.rs: {}", public.lines().nth(1).unwrap_or_default());
    Ok(())
}

#[cfg(windows)]
mod platform {
    use std::path::{Path, PathBuf};

    use shipfitter::{
        Result,
        build::configure_file,
        package::{Zip, inno_setup},
    };

    pub fn package(root: &Path, release: &Path, dist: &Path, _version: &str) -> Result<Vec<PathBuf>> {
        let exe = release.join("tidality.exe");
        let zip_path = dist.join("tidality.zip");
        let mut zip = Zip::create(&zip_path)?;
        zip.file(&exe, "tidality.exe")?
            .file(&root.join("README.md"), "README.md")?
            .file(&root.join("LICENSE"), "LICENSE.txt")?;
        zip.finish()?;
        let mut outputs = vec![zip_path];

        let iss = dist.join("tidality.iss");
        let release_dir = release.display().to_string();
        let root_dir = root.display().to_string();
        configure_file(
            &root.join("installer/tidality.iss"),
            &iss,
            &[("RELEASE_DIR", release_dir.as_str()), ("ROOT_DIR", root_dir.as_str())],
        )?;
        if inno_setup(&iss)? {
            outputs.push(dist.join("tidality_setup.exe"));
        } else if std::env::var_os("CI").is_some() {
            return Err("the installer wasn't built".into());
        }
        Ok(outputs)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::{
        path::{Path, PathBuf},
        process::Command,
    };

    use shipfitter::{
        Result,
        macos::{DeveloperId, Keychain, MacApp, Notary, dmg, sign_bundle},
        sign::CodeSigner,
    };

    /// Keys beyond the ones shipfitter writes: `tidal://` links open in Tidality.
    const EXTRA_KEYS: &str = "\t<key>CFBundleURLTypes</key>
\t<array>
\t\t<dict>
\t\t\t<key>CFBundleURLName</key>
\t\t\t<string>TIDAL link</string>
\t\t\t<key>CFBundleURLSchemes</key>
\t\t\t<array>
\t\t\t\t<string>tidal</string>
\t\t\t</array>
\t\t</dict>
\t</array>
\t<key>CFBundleDevelopmentRegion</key>
\t<string>en</string>
\t<key>CFBundleInfoDictionaryVersion</key>
\t<string>6.0</string>
\t<key>LSApplicationCategoryType</key>
\t<string>public.app-category.music</string>
\t<key>LSMinimumSystemVersion</key>
\t<string>11.0</string>
\t<key>NSPrincipalClass</key>
\t<string>NSApplication</string>
";

    pub fn package(_root: &Path, release: &Path, dist: &Path, version: &str) -> Result<Vec<PathBuf>> {
        let app = MacApp {
            name: "Tidality",
            identifier: "com.jonathan859.tidality",
            executable: "tidality",
            version,
            icon: None,
            extra: EXTRA_KEYS,
        };
        let bundle = app.bundle(dist, &release.join("tidality"), &[], &[])?;
        check(Command::new("plutil").arg("-lint").arg(bundle.join("Contents/Info.plist")), "Info.plist isn't valid")?;

        // Keep the keychain until signing is done: dropping it deletes it.
        let keychain = Keychain::import_from_env()?;
        let signer = match &keychain {
            Some(keychain) => Some(keychain.signer()),
            None => DeveloperId::from_env(),
        };
        let output = dist.join("tidality.dmg");
        match &signer {
            Some(signer) => {
                sign_bundle(&bundle, &[], signer)?;
                check(
                    Command::new("codesign").args(["--verify", "--strict", "--verbose=2"]).arg(&bundle),
                    "codesign couldn't verify the signed app",
                )?;
                dmg(&bundle, &output)?;
                signer.sign(&output)?;
                match Notary::from_env()? {
                    Some(notary) => notary.notarize(&output)?,
                    None => println!("The notary key (APPSTORE_API_KEY_*) isn't set: the disk image isn't notarized."),
                }
            }
            None => {
                println!("No Developer ID certificate set: the app has only the linker's ad hoc signature.");
                dmg(&bundle, &output)?;
            }
        }
        drop(keychain);
        Ok(vec![output])
    }

    fn check(command: &mut Command, error: &str) -> Result<()> {
        if !command.status()?.success() {
            return Err(error.into());
        }
        Ok(())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use std::path::{Path, PathBuf};

    use shipfitter::Result;

    pub fn package(_: &Path, _: &Path, _: &Path, _: &str) -> Result<Vec<PathBuf>> {
        Err("Packaging is only set up for Windows and macOS.".into())
    }
}
