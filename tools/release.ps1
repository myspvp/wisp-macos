# Builds the program and signs it into dist\ (wisp.exe and update.json), then the Mac's source the same way
# (wisp-mac.zip and update-mac.json). Publishing is a separate step: the first pair goes to the wisp-windows
# releases, the second to wisp-macos.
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

# What an updater reads: the version, and a signature over the version and the file together.
function Write-Signature([string]$name, [byte[]]$file) {
    $message = [byte[]]([Text.Encoding]::UTF8.GetBytes("$version`n") + $file)
    $signature = [Security.Cryptography.ECDsaCng]::new($key).SignData($message, [Security.Cryptography.HashAlgorithmName]::SHA256)
    [IO.File]::WriteAllText("$root\dist\$name", (@{ version = $version; sig = [Convert]::ToHexString($signature) } | ConvertTo-Json -Compress))
}

New-Item -ItemType Directory -Force "$root\dist" | Out-Null
[IO.File]::WriteAllBytes("$root\dist\wisp.exe", $program)
Write-Signature 'update.json' $program
node "$root\tools\package-mac.mjs"; if ($LASTEXITCODE) { throw 'Mac package failed (is Node installed?)' }
Write-Signature 'update-mac.json' ([IO.File]::ReadAllBytes("$root\dist\wisp-mac.zip"))
"Signed $version into $root\dist"
if ((Get-Content "$root\src\update.rs" -Raw) -match 'const RELEASES: &str = "";') { "Note: src\update.rs has no release address yet, this build will not update itself." }
