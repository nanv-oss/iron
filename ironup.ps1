# ironup.ps1 - download and install the latest Iron compiler and Ferrite release.
$ErrorActionPreference = 'Stop'

$repo = if ($env:IRON_REPO) { $env:IRON_REPO } else { 'nanv-oss/iron' }
$asset = 'ironc-windows-x86_64.zip'

if (-not [Environment]::Is64BitOperatingSystem) {
    throw 'ironup: 64-bit Windows is required'
}

$installDir = if ($env:IRON_INSTALL_DIR) {
    $env:IRON_INSTALL_DIR
} elseif ($env:LOCALAPPDATA) {
    Join-Path $env:LOCALAPPDATA 'Programs\Iron'
} else {
    Join-Path $HOME '.iron'
}
$binDir = Join-Path $installDir 'bin'
$runtimeDir = Join-Path $installDir 'runtime'

$version = $env:IRON_VERSION
if ($env:IRON_DOWNLOAD_URL) {
    $url = $env:IRON_DOWNLOAD_URL
} elseif ($version) {
    $url = "https://github.com/$repo/releases/download/$version/$asset"
} else {
    $url = "https://github.com/$repo/releases/latest/download/$asset"
}

$tempDir = Join-Path ([IO.Path]::GetTempPath()) ("ironup-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $tempDir | Out-Null

try {
    $zipPath = Join-Path $tempDir $asset
    $extractDir = Join-Path $tempDir 'extract'
    Write-Host "[ironup] Downloading $url"
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    } catch {
    }
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zipPath
    Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force

    $stage = Join-Path $extractDir 'ironc-windows-x86_64'
    if (-not (Test-Path -LiteralPath $stage)) {
        $found = Get-ChildItem -LiteralPath $extractDir -Directory | Select-Object -First 1
        if (-not $found) {
            throw 'ironup: release archive has an unexpected layout'
        }
        $stage = $found.FullName
    }

    $runtimeSource = Join-Path $stage 'runtime'
    if (-not (Test-Path -LiteralPath $runtimeSource)) {
        throw 'ironup: release archive does not contain the Iron runtime'
    }

    New-Item -ItemType Directory -Force -Path $binDir | Out-Null
    foreach ($tool in @('ironc.exe', 'ironlint.exe', 'ironfmt.exe', 'ironlsp.exe', 'ferrite.exe')) {
        $toolPath = Join-Path $stage $tool
        if (-not (Test-Path -LiteralPath $toolPath)) {
            throw "ironup: release archive is missing $tool"
        }
        Copy-Item -LiteralPath $toolPath -Destination (Join-Path $binDir $tool) -Force
    }

    if (Test-Path -LiteralPath $runtimeDir) {
        Remove-Item -LiteralPath $runtimeDir -Recurse -Force
    }
    Copy-Item -LiteralPath $runtimeSource -Destination $runtimeDir -Recurse -Force

    $normalizedBin = $binDir.TrimEnd('\')
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $entries = @()
    if ($userPath) {
        $entries = @($userPath -split ';' | Where-Object { $_ -ne '' })
    }
    $alreadyInUserPath = $false
    foreach ($entry in $entries) {
        if ($entry.TrimEnd('\') -ieq $normalizedBin) {
            $alreadyInUserPath = $true
            break
        }
    }
    if (-not $alreadyInUserPath) {
        $entries += $binDir
        [Environment]::SetEnvironmentVariable('Path', ($entries -join ';'), 'User')
    }

    $alreadyInProcess = $false
    foreach ($entry in @($env:Path -split ';')) {
        if ($entry.TrimEnd('\') -ieq $normalizedBin) {
            $alreadyInProcess = $true
            break
        }
    }
    if (-not $alreadyInProcess) {
        $env:Path = "$binDir;$env:Path"
    }

    Write-Host ''
    Write-Host "[ironup] Installed ironc and ferrite into $binDir"
    Write-Host "[ironup] Added $binDir to your user PATH"
    Write-Host '[ironup] Restart your terminal if the commands are not available yet.'
} finally {
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force
    }
}
