# Release signing keys

`minisign.pub` is the public key that official clink MCP builds embed (see `build.rs`), and
`install.ps1` carries a copy that a test compares with it. Both the in-app updater and
`install.ps1` refuse a release whose `SHA256SUMS.txt.minisig` is missing or does not verify against
it.

The matching secret key is stored only as the `MINISIGN_SECRET_KEY` repository secret, which the
release workflow uses to sign `SHA256SUMS.txt`. Without `minisign.pub`, builds embed no key and only
the SHA-256 checksums are checked. To create or replace the key pair:

```powershell
cargo run --example release -- keygen $env:TEMP\clink-keys
gh secret set MINISIGN_SECRET_KEY < $env:TEMP\clink-keys\minisign.key
Copy-Item $env:TEMP\clink-keys\minisign.pub keys\minisign.pub
Remove-Item -Recurse $env:TEMP\clink-keys   # never commit the secret key
```

Then put the key line of `minisign.pub` (the second line) in `$ReleasePublicKey` in `install.ps1`
and commit both. The release workflow signs `SHA256SUMS.txt` and fails if the secret is missing.
