[CmdletBinding()]
param(
    [string] $Iscc
)

$ErrorActionPreference = 'Stop'
if (-not $Iscc) {
    $Iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
    if (-not $Iscc) {
        $Iscc = Join-Path ([Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) 'Inno Setup 6\ISCC.exe'
    }
}
if (-not (Test-Path -LiteralPath $Iscc -PathType Leaf)) {
    throw 'Install Inno Setup 6.7 or newer and pass its ISCC.exe path with -Iscc.'
}
$Iscc = (Resolve-Path -LiteralPath $Iscc).Path

$repo = Split-Path $PSScriptRoot -Parent
$target = 'x86_64-pc-windows-msvc'
$dist = Join-Path $repo 'dist'
$originalFlags = $env:CARGO_ENCODED_RUSTFLAGS
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
$remap = [ordered]@{}
$remap[$env:USERPROFILE] = '/user'
$remap[$cargoHome] = '/.cargo'
$remap[$rustupHome] = '/.rustup'
$remap[$repo] = '/workspace'
Push-Location -LiteralPath $repo
try {
    $flags = foreach ($path in $remap.Keys) {
        "--remap-path-prefix=$path=$($remap[$path])"
        "--remap-path-prefix=$($path.Replace('\', '/'))=$($remap[$path])"
    }
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
    cargo build --locked --release --target $target --target-dir target
    if ($LASTEXITCODE -ne 0) { throw 'Cargo release build failed.' }

    $json = cargo metadata --locked --format-version 1 --filter-platform $target
    if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed.' }
    $metadata = $json | ConvertFrom-Json
    $application = $metadata.packages | Where-Object id -EQ $metadata.resolve.root
    New-Item -ItemType Directory -Path $dist -Force | Out-Null
    & (Join-Path $PSScriptRoot 'Write-ThirdPartyNotices.ps1') -Metadata $metadata -Destination (Join-Path $dist 'THIRD-PARTY-NOTICES.txt')

    & $Iscc "/DAppVersion=$($application.version)" (Join-Path $repo 'installer\JellyfinConsole.iss')
    if ($LASTEXITCODE -ne 0) { throw 'Inno Setup compilation failed.' }
    $installer = Join-Path $dist "JellyfinConsole-$($application.version)-windows-x64-setup.exe"
    $source = Join-Path $dist "JellyfinConsole-$($application.version)-source.zip"
    $sourceNames = @('.gitattributes','.gitignore','Cargo.toml','Cargo.lock','build.rs','LICENSE',
        'README.md','CHANGELOG.md','CONTRIBUTING.md','SECURITY.md')
    $files = foreach ($name in $sourceNames) { Get-Item -LiteralPath (Join-Path $repo $name) }
    foreach ($directory in @('.github','assets','installer','licenses','scripts','src','ui')) {
        $files += Get-ChildItem -LiteralPath (Join-Path $repo $directory) -File -Recurse -Force
    }
    $extensions = @('.css','.html','.ico','.iss','.js','.md','.ps1','.rc','.rs','.toml','.txt','.yml')
    $stream = [IO.File]::Open($source, [IO.FileMode]::Create)
    try {
        $archive = [IO.Compression.ZipArchive]::new($stream, [IO.Compression.ZipArchiveMode]::Create)
        try {
            foreach ($file in $files | Sort-Object FullName) {
                if (($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                    ($file.Name -notin $sourceNames -and $file.Extension -notin $extensions)) {
                    throw "Unexpected source entry $($file.Name)"
                }
                $relative = [IO.Path]::GetRelativePath($repo, $file.FullName).Replace('\', '/')
                [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                    $archive, $file.FullName, "jellyfin-console/$relative",
                    [IO.Compression.CompressionLevel]::Optimal)
            }
        } finally { $archive.Dispose() }
    } finally { $stream.Dispose() }
    $notices = Join-Path $dist 'THIRD-PARTY-NOTICES.txt'
    $manifest = Join-Path $dist 'SHA256SUMS.txt'
    $manifestLines = foreach ($file in @($source,$installer,$notices)) {
        $sha256 = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
        "$sha256  $([IO.Path]::GetFileName($file))"
    }
    $manifestLines | Set-Content -LiteralPath $manifest -Encoding ascii
    Get-Item -LiteralPath $installer,$source,$notices,$manifest
} finally {
    Pop-Location
    $env:CARGO_ENCODED_RUSTFLAGS = $originalFlags
}
