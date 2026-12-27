# ironup.ps1 - install, update, or uninstall the latest Iron compiler and Ferrite.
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
$tools = @('ironc.exe', 'ironlint.exe', 'ironfmt.exe', 'ironlsp.exe', 'ferrite.exe')

function Show-Banner {
    $art = @'
   ___                 _____          _ _ _
  |_ _|_ __ ___  _ __ |  ___|__ _ __ (_) | |_ ___
   | || '__/ _ \| '_ \| |_ / _ \ '__|| | | __/ _ \
   | || | | (_) | | | |  _|  __/ |   | | | ||  __/
  |___|_|  \___/|_| |_||_|  \___|_|   |_|_|\__\___|
'@
    Write-Host ''
    Write-Host $art -ForegroundColor Cyan
    Write-Host '             Iron compiler + Ferrite build system' -ForegroundColor Magenta
    Write-Host '  ================================================================' -ForegroundColor DarkGray
    Write-Host ''
}

function Read-MenuChoice {
    param(
        [string]$Prompt,
        [string[]]$Options
    )
    while ($true) {
        $answer = Read-Host $Prompt
        if ($null -eq $answer) {
            throw 'ironup: input closed while waiting for a selection'
        }
        $normalized = $answer.Trim().ToLowerInvariant()
        if ($Options -contains $normalized) {
            return $normalized
        }
        Write-Host "Invalid selection. Choose one of: $($Options -join ', ')" -ForegroundColor Yellow
    }
}

function Get-Action {
    if ($env:IRONUP_ACTION) {
        $value = $env:IRONUP_ACTION.Trim().ToLowerInvariant()
        if ($value -in @('install', 'update', 'i')) { return 'install' }
        if ($value -in @('uninstall', 'remove', 'u')) { return 'uninstall' }
        if ($value -in @('quit', 'exit', 'q')) { return 'quit' }
        throw "ironup: invalid IRONUP_ACTION '$env:IRONUP_ACTION' (use install, uninstall, or quit)"
    }
    Write-Host 'What would you like to do?' -ForegroundColor White
    Write-Host '  1) Install or update Iron and Ferrite'
    Write-Host '  2) Uninstall Iron and Ferrite'
    Write-Host '  3) Quit'
    $choice = Read-MenuChoice -Prompt 'Select [1-3]' -Options @('1', '2', '3', 'install', 'update', 'uninstall', 'quit')
    if ($choice -in @('1', 'install', 'update')) { return 'install' }
    if ($choice -in @('2', 'uninstall')) { return 'uninstall' }
    return 'quit'
}

function Get-Channel {
    if ($env:IRONUP_CHANNEL) {
        $value = $env:IRONUP_CHANNEL.Trim().ToLowerInvariant()
        if ($value -in @('1', 'release', 'stable', 'latest')) { return 'release' }
        if ($value -in @('2', 'prerelease', 'pre', 'beta')) { return 'prerelease' }
        throw "ironup: invalid IRONUP_CHANNEL '$env:IRONUP_CHANNEL' (use release or prerelease)"
    }
    Write-Host ''
    Write-Host 'Which release channel would you like?' -ForegroundColor White
    Write-Host '  1) Latest release (stable)'
    Write-Host '  2) Latest prerelease'
    $choice = Read-MenuChoice -Prompt 'Select [1-2]' -Options @('1', '2', 'release', 'stable', 'latest', 'prerelease', 'pre', 'beta')
    if ($choice -in @('1', 'release', 'stable', 'latest')) { return 'release' }
    return 'prerelease'
}

function Resolve-DownloadUrl {
    param([string]$Channel)
    if ($env:IRON_DOWNLOAD_URL) {
        return $env:IRON_DOWNLOAD_URL
    }
    if ($env:IRON_VERSION) {
        return "https://github.com/$repo/releases/download/$($env:IRON_VERSION)/$asset"
    }
    if ($Channel -eq 'prerelease') {
        $headers = @{ 'User-Agent' = 'ironup'; 'Accept' = 'application/vnd.github+json' }
        $apiBase = if ($env:IRON_API_BASE_URL) { $env:IRON_API_BASE_URL.TrimEnd('/') } else { 'https://api.github.com' }
        $releases = Invoke-RestMethod -Headers $headers -Uri "$apiBase/repos/$repo/releases?per_page=30"
        foreach ($release in @($releases)) {
            if ($release.prerelease -eq $true) {
                foreach ($releaseAsset in @($release.assets)) {
                    if ($releaseAsset.name -eq $asset -and $releaseAsset.browser_download_url) {
                        return [string]$releaseAsset.browser_download_url
                    }
                }
            }
        }
        throw 'ironup: no prerelease release with the Windows artifact was found'
    }
    return "https://github.com/$repo/releases/latest/download/$asset"
}

function Test-PathContains {
    param(
        [string]$PathValue,
        [string]$Directory
    )
    if (-not $PathValue) { return $false }
    $normalized = $Directory.TrimEnd('\')
    foreach ($entry in @($PathValue -split ';')) {
        if ($entry.TrimEnd('\') -ieq $normalized) { return $true }
    }
    return $false
}

function Add-ToUserPath {
    param([string]$Directory)
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not (Test-PathContains -PathValue $userPath -Directory $Directory)) {
        $newPath = if ($userPath) { "$userPath;$Directory" } else { $Directory }
        [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
    }
    if (-not (Test-PathContains -PathValue $env:Path -Directory $Directory)) {
        $env:Path = if ($env:Path) { "$Directory;$env:Path" } else { $Directory }
    }
}

function Remove-FromUserPath {
    param([string]$Directory)
    $normalized = $Directory.TrimEnd('\')
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if ($userPath) {
        $filtered = @($userPath -split ';' | Where-Object { $_ -ne '' -and $_.TrimEnd('\') -ine $normalized })
        $newPath = $filtered -join ';'
        if ($newPath -ne $userPath) {
            [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
        }
    }
    if ($env:Path) {
        $filteredProcess = @($env:Path -split ';' | Where-Object { $_ -ne '' -and $_.TrimEnd('\') -ine $normalized })
        $env:Path = $filteredProcess -join ';'
    }
}

function Install-Release {
    param([string]$Channel)
    $isUpdate = Test-Path -LiteralPath (Join-Path $binDir 'ironc.exe')
    $verb = if ($isUpdate) { 'Updating' } else { 'Installing' }
    Write-Host "[ironup] $verb Iron and Ferrite ($Channel)" -ForegroundColor Green
    $url = Resolve-DownloadUrl -Channel $Channel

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
        foreach ($tool in $tools) {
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

        Add-ToUserPath -Directory $binDir

        Write-Host ''
        if ($isUpdate) {
            Write-Host "[ironup] Updated ironc and ferrite in $binDir" -ForegroundColor Green
        } else {
            Write-Host "[ironup] Installed ironc and ferrite into $binDir" -ForegroundColor Green
        }
        Write-Host "[ironup] Added $binDir to your user PATH"
        Write-Host '[ironup] Restart your terminal if the commands are not available yet.'
    } finally {
        if (Test-Path -LiteralPath $tempDir) {
            Remove-Item -LiteralPath $tempDir -Recurse -Force
        }
    }
}

function Uninstall-Release {
    $removed = $false
    if (Test-Path -LiteralPath $binDir) {
        foreach ($tool in $tools) {
            $toolPath = Join-Path $binDir $tool
            if (Test-Path -LiteralPath $toolPath) {
                Remove-Item -LiteralPath $toolPath -Force
                $removed = $true
            }
        }
    }
    if (Test-Path -LiteralPath $runtimeDir) {
        Remove-Item -LiteralPath $runtimeDir -Recurse -Force
        $removed = $true
    }
    if ((Test-Path -LiteralPath $binDir) -and -not (Get-ChildItem -LiteralPath $binDir -Force)) {
        Remove-Item -LiteralPath $binDir -Force
    }
    if ((Test-Path -LiteralPath $installDir) -and -not (Get-ChildItem -LiteralPath $installDir -Force)) {
        Remove-Item -LiteralPath $installDir -Force
    }
    Remove-FromUserPath -Directory $binDir

    if ($removed) {
        Write-Host "[ironup] Uninstalled Iron and Ferrite from $installDir" -ForegroundColor Green
    } else {
        Write-Host "[ironup] No Iron or Ferrite installation was found in $installDir" -ForegroundColor Yellow
    }
}

Show-Banner
$action = Get-Action

if ($action -eq 'quit') {
    Write-Host '[ironup] Bye!' -ForegroundColor DarkGray
} elseif ($action -eq 'uninstall') {
    Uninstall-Release
} else {
    $channel = Get-Channel
    Install-Release -Channel $channel
}
