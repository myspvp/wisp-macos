# Builds the program and signs it into dist\ (wisp.exe and update.json). Publishing those two is a separate step.
# The first run makes the signing key. Without that key no sent copy can ever be updated again.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$keyFile = "$env:USERPROFILE\.wisp\update.key"
$public = "$root\src\update.pub"

if (-not (Test-Path $keyFile)) {
    if (Test-Path $public) { throw "The signing key $keyFile is missing. A new one would lock out every copy already sent." }
    $how = [Security.Cryptography.CngKeyCreationParameters]::new()
    $how.ExportPolicy = 'AllowPlaintextExport'
    $key = [Security.Cryptography.CngKey]::Create([Security.Cryptography.CngAlgorithm]::ECDsaP256, $null, $how)
    New-Item -ItemType Directory -Force (Split-Path $keyFile) | Out-Null
    [IO.File]::WriteAllBytes($keyFile, $key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPrivateBlob))
    [IO.File]::WriteAllBytes($public, $key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob))
    "New signing key: $keyFile"
}

$cargo = if (Get-Command cargo -ErrorAction SilentlyContinue) { 'cargo' } else { "$env:USERPROFILE\.cargo\bin\cargo.exe" }
Push-Location $root
try { & $cargo build --release; if ($LASTEXITCODE) { throw 'Build failed' } } finally { Pop-Location }

$version = [regex]::Match((Get-Content "$root\Cargo.toml" -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
$program = [IO.File]::ReadAllBytes("$root\target\release\wisp.exe")
$key = [Security.Cryptography.CngKey]::Import([IO.File]::ReadAllBytes($keyFile), [Security.Cryptography.CngKeyBlobFormat]::EccPrivateBlob)
$message = [byte[]]([Text.Encoding]::UTF8.GetBytes("$version`n") + $program)
$signature = [Security.Cryptography.ECDsaCng]::new($key).SignData($message, [Security.Cryptography.HashAlgorithmName]::SHA256)

New-Item -ItemType Directory -Force "$root\dist" | Out-Null
[IO.File]::WriteAllBytes("$root\dist\wisp.exe", $program)
[IO.File]::WriteAllText("$root\dist\update.json", (@{ version = $version; sig = [Convert]::ToHexString($signature) } | ConvertTo-Json -Compress))
"Signed $version into $root\dist"
if ((Get-Content "$root\src\update.rs" -Raw) -match 'const RELEASES: &str = "";') { "Note: src\update.rs has no release address yet, this build will not update itself." }
