<#
.SYNOPSIS
Renders the README's clips and pictures into docs/media.

.DESCRIPTION
Every picture shows the synthetic PC of crates/wtm-gui/src/demo_media.rs.
Nothing is read from this computer. Clips run one after another, each on one
GPU device, so the graphics driver's memory stays bounded.
Needs ffmpeg with libwebp on PATH. The build is optimized and has its own
target folder, target/media; the first one takes several minutes.
#>
param([string[]]$Clip = @('live-map', 'processes', 'performance', 'incidents', 'file-owners', 'ports'))
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$frames = Join-Path $root 'target/demo-media'
$media = Join-Path $root 'docs/media'
New-Item -ItemType Directory -Force $frames, $media | Out-Null
$env:CARGO_PROFILE_DEV_OPT_LEVEL = '1'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_TARGET_DIR = Join-Path $root 'target/media'
$env:WTM_DEMO_OUTPUT = $frames
foreach ($name in $Clip) {
    $env:WTM_DEMO_CLIP = $name
    cargo test --locked -p wtm-gui --features visual-tests render_demo_clip -- --ignored --test-threads=1
    if ($LASTEXITCODE) { throw "Rendering $name failed" }
    # The live map moves all over: drawn at 20 frames a second, and packed
    # harder to stay near 1 MB.
    $rate, $filter, $quality = if ($name -eq 'live-map') { 20, 'fps=12,', 50 } else { 10, '', 72 }
    $raw = Join-Path $frames "$name.rgba"
    ffmpeg -v error -y -f rawvideo -pix_fmt rgba -s 1344x980 -r $rate -i $raw `
        -vf "${filter}scale=1008:-1:flags=lanczos" -c:v libwebp_anim -lossless 0 -q:v $quality `
        -compression_level 5 -loop 0 (Join-Path $media "$name.webp")
    if ($LASTEXITCODE) { throw "Encoding $name failed" }
    Remove-Item -LiteralPath $raw
}
