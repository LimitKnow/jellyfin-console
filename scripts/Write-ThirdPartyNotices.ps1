[CmdletBinding()]
param(
    [Parameter(Mandatory)] $Metadata,
    [Parameter(Mandatory)] [string] $Destination
)

$ErrorActionPreference = 'Stop'
$licenses = Join-Path (Split-Path $PSScriptRoot -Parent) 'licenses'
$resolvedIds = $Metadata.resolve.nodes.id
$dependencies = $Metadata.packages | Where-Object {
    $_.source -and $_.id -in $resolvedIds
} | Sort-Object name, version

$writer = [IO.StreamWriter]::new($Destination, $false, [Text.UTF8Encoding]::new($false))
try {
    $writer.WriteLine('Jellyfin Console third-party notices')
    $writer.WriteLine('Rust dependencies resolved for x86_64-pc-windows-msvc')

    foreach ($package in $dependencies) {
        $writer.WriteLine()
        $writer.WriteLine("=== $($package.name) $($package.version) ===")
        $writer.WriteLine("License: $($package.license)")
        $writer.WriteLine("Source: $($package.repository)")
        $directory = Split-Path $package.manifest_path -Parent
        $licensePattern = '^(LICEN[CS]E|COPYING|NOTICE|COPYRIGHT|UNLICENSE)($|[-_.])'
        $files = @(Get-ChildItem -LiteralPath $directory -File | Where-Object Name -Match $licensePattern)
        if ($package.license_file) {
            $files += Get-Item -LiteralPath (Join-Path $directory $package.license_file)
        }
        if (-not $files -and $package.name -in @('webview2-com', 'webview2-com-macros', 'webview2-com-sys')) {
            $files = @(Get-Item -LiteralPath (Join-Path $licenses 'webview2-rs-MIT.txt'))
        }
        if (-not $files) {
            throw "No license text found for $($package.name) $($package.version)."
        }
        foreach ($file in $files | Sort-Object FullName -Unique) {
            $writer.WriteLine()
            $writer.WriteLine("[ $($file.Name) ]")
            $writer.WriteLine([IO.File]::ReadAllText($file.FullName))
        }
    }

    $writer.WriteLine()
    $writer.WriteLine('=== Rust standard library, WebView2 SDK and Inno Setup ===')
    foreach ($file in Get-ChildItem -LiteralPath $licenses -File | Where-Object Name -NE 'webview2-rs-MIT.txt' | Sort-Object Name) {
        $writer.WriteLine()
        $writer.WriteLine("[ $($file.Name) ]")
        $writer.WriteLine([IO.File]::ReadAllText($file.FullName))
    }
} finally {
    $writer.Dispose()
}
