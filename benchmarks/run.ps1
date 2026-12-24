# Iron benchmark suite.
#
# Compiles equivalent Iron and C programs with the same optimizer (/O2 or -O2)
# and reports the best-of-N wall time for each. Also measures compiler
# throughput on the module example.
#
# Usage: powershell -ExecutionPolicy Bypass -File benchmarks/run.ps1

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$ironc = Join-Path $root 'target\release\ironc.exe'
if (!(Test-Path $ironc)) {
    throw 'Build the compiler first: cargo build --release -p ironc'
}

$out = Join-Path $PSScriptRoot 'out'
Remove-Item $out -Recurse -Force -ErrorAction SilentlyContinue
$obj = Join-Path $out 'obj'
New-Item -ItemType Directory -Force -Path $obj | Out-Null

# --- Build the C baselines with MSVC ---------------------------------------
$vswhere = 'C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe'
if (!(Test-Path $vswhere)) {
    throw 'vswhere.exe not found; this script currently uses MSVC'
}
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
$vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvars64.bat'
$cLines = @()
Get-ChildItem (Join-Path $PSScriptRoot 'c') -Filter *.c | ForEach-Object {
    $exe = Join-Path $out ($_.BaseName + '_c.exe')
    $objFile = Join-Path $obj ($_.BaseName + '.obj')
    $cLines += "cl /nologo /O2 /GL /Fe:`"$exe`" /Fo:`"$objFile`" `"$($_.FullName)`" /link /LTCG"
}
$bat = Join-Path $out 'build_c.bat'
$script = "@echo off`r`ncall `"$vcvars`" >nul`r`n" + ($cLines -join "`r`n") + "`r`n"
Set-Content -Path $bat -Value $script -Encoding ASCII
cmd /c $bat | Out-Null
if ($LASTEXITCODE -ne 0) {
    throw 'C baseline build failed'
}

# --- Build the Iron versions ------------------------------------------------
Get-ChildItem (Join-Path $PSScriptRoot 'iron') -Filter *.fe | ForEach-Object {
    $exe = Join-Path $out ($_.BaseName + '_iron.exe')
    & $ironc $_.FullName --release -o $exe | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "ironc failed on $($_.Name)"
    }
}

# --- Time them --------------------------------------------------------------
function Get-BestMs([string]$exe, [int]$runs = 5) {
    $best = [double]::PositiveInfinity
    for ($i = 0; $i -lt $runs; $i++) {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        & $exe | Out-Null
        $sw.Stop()
        if ($sw.Elapsed.TotalMilliseconds -lt $best) {
            $best = $sw.Elapsed.TotalMilliseconds
        }
    }
    return $best
}

$names = @('fib', 'loop_sum', 'vec_sum', 'sieve', 'hashmap', 'string_build', 'insertion_sort')
'{0,-16} {1,12} {2,12} {3,10}' -f 'benchmark', 'iron (ms)', 'c (ms)', 'iron/c'
foreach ($name in $names) {
    $ironExe = Join-Path $out "${name}_iron.exe"
    $cExe = Join-Path $out "${name}_c.exe"
    if (!(Test-Path $ironExe) -or !(Test-Path $cExe)) {
        continue
    }
    & $ironExe | Out-Null
    & $cExe | Out-Null
    $im = Get-BestMs $ironExe
    $cm = Get-BestMs $cExe
    '{0,-16} {1,12:N1} {2,12:N1} {3,10:N2}' -f $name, $im, $cm, ($im / $cm)
}

# --- Compiler throughput ----------------------------------------------------
$example = Join-Path $root 'examples\modules\root.fe'
$sw = [System.Diagnostics.Stopwatch]::StartNew()
for ($i = 0; $i -lt 10; $i++) {
    & $ironc $example --check | Out-Null
}
$sw.Stop()
''
'ironc --check (modules example), average of 10 runs: {0:N1} ms' -f ($sw.Elapsed.TotalMilliseconds / 10)
