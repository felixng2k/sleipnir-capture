[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Python,
    [Parameter(Mandatory)] [string] $OpenCvDir,
    [Parameter(Mandatory)] [string] $OnnxRuntimeRoot,
    [string] $CMake = 'cmake',
    [string] $RapidOcrSource,
    [string[]] $OpenCvRuntime = @()
)

$ErrorActionPreference = 'Stop'

function Invoke-BuildStep {
    param([string] $Program, [string[]] $Arguments)
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Program exited with code $LASTEXITCODE."
    }
}

$pythonExe = (Resolve-Path -LiteralPath $Python).Path
$opencv = (Resolve-Path -LiteralPath $OpenCvDir).Path
$runtime = (Resolve-Path -LiteralPath $OnnxRuntimeRoot).Path
$cmakeExe = (Get-Command $CMake -CommandType Application).Source
$cpackExe = Join-Path (Split-Path -Parent $cmakeExe) 'cpack.exe'
if (-not (Test-Path -LiteralPath $cpackExe -PathType Leaf)) {
    throw "Could not find cpack.exe beside $cmakeExe."
}

$targetDir = Join-Path (Split-Path -Parent $PSScriptRoot) 'target'
$modelsDir = Join-Path $targetDir 'ocr-models'
$buildDir = Join-Path $targetDir 'ocr-native'
$packageDir = Join-Path $buildDir 'packages'
$configuration = @(
    '-S', $PSScriptRoot, '-B', $buildDir, '-A', 'x64',
    "-DONNXRUNTIME_ROOT=$runtime", "-DOpenCV_DIR=$opencv", "-DOCR_MODELS=$modelsDir"
)
if ($RapidOcrSource) {
    $upstream = (Resolve-Path -LiteralPath $RapidOcrSource).Path
    $configuration += "-DFETCHCONTENT_SOURCE_DIR_RAPIDOCR=$upstream"
}
if ($OpenCvRuntime) {
    $dependencies = $OpenCvRuntime | ForEach-Object { (Resolve-Path -LiteralPath $_).Path }
    $configuration += "-DOCR_OPENCV_RUNTIME_FILES=$($dependencies -join ';')"
}

Invoke-BuildStep $pythonExe @((Join-Path $PSScriptRoot 'extract_models.py'), $modelsDir)
Invoke-BuildStep $cmakeExe $configuration
Invoke-BuildStep $cmakeExe @('--build', $buildDir, '--config', 'Release')
Invoke-BuildStep $cpackExe @('--config', (Join-Path $buildDir 'CPackConfig.cmake'), '-C', 'Release', '-B', $packageDir)

$archive = Get-ChildItem -LiteralPath $packageDir -Filter 'SleipnirCapture-OCR-Windows-*.zip' -File |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $archive) {
    throw "The Windows OCR ZIP was not created in $packageDir."
}
Invoke-BuildStep $pythonExe @((Join-Path $PSScriptRoot 'smoke_windows.py'), $archive.FullName)
Write-Output $archive.FullName
