//! Release signing for clink MCP, used by the release workflow and to set it up.
//!
//! ```text
//! cargo run --example release -- keygen <out-dir>          # minisign.key (secret) and minisign.pub
//! cargo run --example release -- sign <secret-key> <file>  # writes <file>.minisig
//! cargo run --example release -- verify <public-key> <file>
//! ```
//!
//! The secret key is unencrypted so CI can use it without a password: keep it only as the
//! `MINISIGN_SECRET_KEY` repository secret and delete local copies. See keys/README.md.

use std::fs;
use std::path::{Path, PathBuf};

use minisign::{KeyPair, PublicKeyBox, SecretKeyBox, SignatureBox};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn keygen(out_dir: &Path) -> Result<()> {
    let secret = out_dir.join("minisign.key");
    let public = out_dir.join("minisign.pub");
    if secret.exists() || public.exists() {
        return Err(format!(
            "{} already holds a key; refusing to overwrite it",
            out_dir.display()
        )
        .into());
    }
    fs::create_dir_all(out_dir)?;
    let pair = KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)?;
    fs::write(
        &secret,
        pair.sk
            .to_box(Some("clink MCP release signing key"))?
            .into_string(),
    )?;
    fs::write(&public, pair.pk.to_box()?.into_string())?;
    println!(
        "Secret key: {} (store it as the MINISIGN_SECRET_KEY secret, then delete it)",
        secret.display()
    );
    println!(
        "Public key: {} (commit it as keys/minisign.pub)",
        public.display()
    );
    Ok(())
}

fn signature_path(file: &Path) -> PathBuf {
    let mut path = file.as_os_str().to_owned();
    path.push(".minisig");
    PathBuf::from(path)
}

fn sign(secret_key: &Path, file: &Path) -> Result<PathBuf> {
    let key = SecretKeyBox::from_string(&fs::read_to_string(secret_key)?)?
        .into_unencrypted_secret_key()?;
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("the file has no name")?;
    let data =
        fs::File::open(file).map_err(|err| format!("could not open {}: {err}", file.display()))?;
    let signature = minisign::sign(None, &key, data, Some(&format!("file:{name}")), None)?;
    let out = signature_path(file);
    fs::write(&out, signature.into_string())?;
    Ok(out)
}

fn verify(public_key: &Path, file: &Path) -> Result<()> {
    let key = PublicKeyBox::from_string(&fs::read_to_string(public_key)?)?.into_public_key()?;
    let signature = SignatureBox::from_string(&fs::read_to_string(signature_path(file))?)?;
    minisign::verify(&key, &signature, fs::File::open(file)?, true, false, false)?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["keygen", dir] => keygen(Path::new(dir)),
        ["sign", key, file] => {
            let out = sign(Path::new(key), Path::new(file))?;
            println!("Wrote {}", out.display());
            Ok(())
        }
        ["verify", key, file] => {
            verify(Path::new(key), Path::new(file))?;
            println!("Signature OK");
            Ok(())
        }
        _ => Err("usage: release keygen <out-dir> | sign <secret-key> <file> | verify <public-key> <file>".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_and_verifies_a_file() {
        let dir = std::env::temp_dir().join(format!("clink-release-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        keygen(&dir).unwrap();
        let file = dir.join("SHA256SUMS.txt");
        fs::write(
            &file,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  clink-mcp-v1.0.0-setup.exe\n",
        )
        .unwrap();
        let signature =
            fs::read_to_string(sign(&dir.join("minisign.key"), &file).unwrap()).unwrap();
        let lines: Vec<&str> = signature.lines().collect();
        assert_eq!(lines.len(), 4);
        // "RU" is the base64 of "ED": the prehashed variant install.ps1 expects.
        assert!(lines[1].starts_with("RU"), "{}", lines[1]);
        assert_eq!(lines[2], "trusted comment: file:SHA256SUMS.txt");
        verify(&dir.join("minisign.pub"), &file).unwrap();

        let other = dir.join("other");
        keygen(&other).unwrap();
        assert!(verify(&other.join("minisign.pub"), &file).is_err());
        fs::write(&file, "tampered  clink.zip\n").unwrap();
        assert!(verify(&dir.join("minisign.pub"), &file).is_err());
        assert!(keygen(&dir).is_err(), "keygen must not overwrite keys");
        let _ = fs::remove_dir_all(dir);
    }
}
