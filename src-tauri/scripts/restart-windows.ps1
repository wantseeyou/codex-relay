param([ValidateSet('discover','stop','start','quiescent')][string]$Action, [string]$TargetFile)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$held = [Collections.Generic.List[object]]::new()

# 按实际可执行路径识别桌面进程，避免匹配同名 CLI。
function Get-ClientProcesses($Client) {
    $processes = @(Get-Process -Name $Client.name -ErrorAction SilentlyContinue)
    foreach ($process in $processes) {
        if ($process.HasExited) { continue }
        if (-not $process.Path) { throw ('Cannot inspect client process PID ' + $process.Id) }
        if ($process.Path -eq $Client.path -and $process.SessionId -eq [CodexRelay.WindowsClientProcess]::CurrentSessionId) { $process }
    }
}

try {
    if ($Action -eq 'discover') {
        $entries = @(Get-StartApps | Where-Object { $_.Name -match '^(Codex|ChatGPT)$' } | Sort-Object @{Expression={if ($_.Name -eq 'Codex') {0} else {1}}})
        $main = Get-Process -Name Codex,ChatGPT -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.MainWindowHandle -ne 0 -and $_.Path -notmatch '\\(resources|bin|vendor|node_modules)\\' } | Select-Object -First 1
        if ($main) {
            $entry = $entries | Where-Object { $_.Name -eq $main.ProcessName } | Select-Object -First 1
            $appId = if ($entry) { $entry.AppID } else { '' }
            if ($main.Path -match '\\WindowsApps\\') {
                $package = Get-AppxPackage | Where-Object { $_.InstallLocation -and $main.Path.StartsWith(($_.InstallLocation.TrimEnd('\') + '\'), [StringComparison]::OrdinalIgnoreCase) } | Select-Object -First 1
                if (-not $package) { throw 'Cannot resolve the running MSIX package identity' }
                $manifest = Get-AppxPackageManifest -Package $package.PackageFullName
                $application = $manifest.Package.Applications.Application | Where-Object { $_.Executable -and (Join-Path $package.InstallLocation $_.Executable) -eq $main.Path } | Select-Object -First 1
                if (-not $application) { throw 'Cannot resolve the running MSIX application identity' }
                $appId = $package.PackageFamilyName + '!' + $application.Id
            }
            @{ path=$main.Path; appId=$appId; name=$main.ProcessName } | ConvertTo-Json -Compress
        } else {
            $entry = $entries | Select-Object -First 1
            $exe = $null
            if ($entry -and $entry.AppID -match '^([^!]+)!(.+)$') {
                $family = $Matches[1]
                $applicationId = $Matches[2]
                $package = Get-AppxPackage | Where-Object { $_.PackageFamilyName -eq $family } | Select-Object -First 1
                if ($package) {
                    $manifest = Get-AppxPackageManifest -Package $package.PackageFullName
                    $application = $manifest.Package.Applications.Application | Where-Object { $_.Id -eq $applicationId } | Select-Object -First 1
                    if ($application.Executable) { $exe = Join-Path $package.InstallLocation $application.Executable }
                }
            }
            if (-not $exe -and $entry) {
                if ($entry.AppID -match '\.exe$' -and (Test-Path -LiteralPath $entry.AppID -PathType Leaf)) {
                    $exe = $entry.AppID
                } else {
                    $menus = @([Environment]::GetFolderPath('StartMenu'), [Environment]::GetFolderPath('CommonStartMenu')) | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Container) }
                    $link = if ($menus) { $menus | Get-ChildItem -Filter ($entry.Name + '.lnk') -Recurse -File | Select-Object -First 1 }
                    if ($link) {
                        $shell = New-Object -ComObject WScript.Shell
                        $exe = $shell.CreateShortcut($link.FullName).TargetPath
                    }
                }
            }
            if (-not $exe) {
                $candidates = @((Join-Path $env:LOCALAPPDATA 'Programs\Codex\Codex.exe'), (Join-Path $env:LOCALAPPDATA 'Programs\Codex\ChatGPT.exe'), (Join-Path $env:LOCALAPPDATA 'Programs\ChatGPT\ChatGPT.exe'), (Join-Path $env:ProgramFiles 'Codex\Codex.exe'))
                $exe = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
            }
            if (-not $exe) { throw 'Client not installed' }
            if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Client executable is missing' }
            @{ path=$exe; appId=$(if ($entry) { $entry.AppID } else { '' }); name=[IO.Path]::GetFileNameWithoutExtension($exe) } | ConvertTo-Json -Compress
        }
        exit 0
    }
    if ($Action -eq 'quiescent') {
        if (@(Get-Process | Where-Object { $_.ProcessName -match '^(codex|codex-app-server(?:-.+)?|codex-(?:aarch64|x86_64)-.+)$' }).Count -gt 0) { throw 'Other Codex writers are running' }
        Write-Output 'ok'
        exit 0
    }
    if (-not ('CodexRelay.WindowsClientProcess' -as [type])) {
        Add-Type -Path (Join-Path $PSScriptRoot 'windows-client.cs')
    }
    $client = Get-Content -LiteralPath $TargetFile -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($client.name -notin @('Codex','ChatGPT') -or -not $client.path) { throw 'Invalid client' }
    $running = @(Get-ClientProcesses $client)
    if ($Action -eq 'stop') {
        if ($running.Count -eq 0) {
            Write-Output 'not_running'
            exit 0
        }
        $images = @{}
        $births = @{}
        foreach ($process in $running) {
            $images[$process.Id] = $client.path
            $births[$process.Id] = $process.StartTime.ToFileTimeUtc()
        }
        $all = @(Get-CimInstance Win32_Process)
        $ids = @($running.Id)
        $root = [IO.Path]::GetDirectoryName($client.path).TrimEnd('\') + '\'
        do {
            $childRows = @($all | Where-Object {
                $_.ParentProcessId -in $ids -and $_.ProcessId -notin $ids -and
                $_.Name -match '^(Codex|ChatGPT|codex-app-server(?:-.+)?|codex-(?:aarch64|x86_64)-.+)\.exe$' -and
                $_.ExecutablePath -and $_.ExecutablePath.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)
            })
            $children = @()
            foreach ($child in $childRows) {
                if (-not $child.CreationDate) { throw ('Cannot inspect child creation time PID ' + $child.ProcessId) }
                $birth = $child.CreationDate.ToFileTimeUtc()
                if ($birth + 10 -lt $births[[int]$child.ParentProcessId]) { continue }
                $images[[int]$child.ProcessId] = $child.ExecutablePath
                $births[[int]$child.ProcessId] = $birth
                $children += [int]$child.ProcessId
            }
            $ids += $children
        } while ($children.Count -gt 0)
        foreach ($process in @(Get-Process -Id $ids -ErrorAction SilentlyContinue)) {
            if ($process.HasExited) { continue }
            $birth = $process.StartTime.ToFileTimeUtc()
            if ([Math]::Abs($birth - $births[$process.Id]) -gt 10) { throw ('Client process identity changed before capture PID ' + $process.Id) }
            $captured = [CodexRelay.WindowsClientProcess]::Capture($process.Id, $images[$process.Id], $birth)
            if ($null -ne $captured) { $held.Add($captured) }
        }
        foreach ($process in $held) { $null = $process.RequestClose() }
        $deadline = [DateTime]::UtcNow.AddMilliseconds(1500)
        while (@($held | Where-Object { -not $_.HasExited }).Count -gt 0 -and [DateTime]::UtcNow -lt $deadline) {
            Start-Sleep -Milliseconds 100
        }
        foreach ($process in $held) { $process.Terminate() }
        $deadline = [DateTime]::UtcNow.AddSeconds(5)
        while (@($held | Where-Object { -not $_.HasExited }).Count -gt 0) {
            if ([DateTime]::UtcNow -ge $deadline) {
                $alive = @($held | Where-Object { -not $_.HasExited } | ForEach-Object { $_.Id })
                throw ('Client did not exit; verified PIDs: ' + ($alive -join ', '))
            }
            Start-Sleep -Milliseconds 100
        }
        if (@(Get-ClientProcesses $client).Count -gt 0) { throw 'A new client process appeared during shutdown; no session files were changed' }
        Write-Output 'stopped'
    } else {
        if ($client.appId -match '!') {
            try { $null = [CodexRelay.WindowsClientProcess]::Activate($client.appId) }
            catch {
                $activationError = $_.Exception.GetBaseException()
                if ($activationError -is [TimeoutException]) { throw }
                if ([CodexRelay.WindowsClientProcess]::IsElevated()) { throw ('MSIX activation failed while elevated; run the configurator without administrator privileges. ' + $activationError.Message) }
                throw
            }
        }
        elseif ($client.path) { Start-Process -FilePath $client.path }
        else { throw 'Missing launch target' }
        $deadline = [DateTime]::UtcNow.AddSeconds(20)
        while (@(Get-ClientProcesses $client | Where-Object { [CodexRelay.WindowsClientProcess]::HasVisibleWindow($_.Id) }).Count -eq 0) {
            if ([DateTime]::UtcNow -ge $deadline) { throw 'Client launch did not produce a visible window; check the registered installation and use normal user privileges for MSIX apps' }
            Start-Sleep -Milliseconds 200
        }
        Write-Output 'started'
    }
    exit 0
} catch {
    $exception = $_.Exception
    while ($exception.InnerException) { $exception = $exception.InnerException }
    $code = if ($exception -is [ComponentModel.Win32Exception]) { $exception.NativeErrorCode } else { $exception.HResult }
    @{ action=$Action; error=$exception.Message; type=$exception.GetType().FullName; code=$code } | ConvertTo-Json -Compress | Write-Output
    exit 1
} finally {
    foreach ($process in $held) { $process.Dispose() }
}
