param([ValidateSet('discover','stop','start','quiescent')][string]$Action, [string]$Target)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
try {
    if ($Action -eq 'discover') {
        $entries = @(Get-StartApps | Where-Object { $_.Name -match '^(Codex|ChatGPT)$' } | Sort-Object @{Expression={if ($_.Name -eq 'Codex') {0} else {1}}})
        $main = Get-Process -Name Codex,ChatGPT -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
        if ($main) {
            $entry = $entries | Where-Object { $_.Name -eq $main.ProcessName } | Select-Object -First 1
            @{ path=$main.Path; appId=$entry.AppID; name=$main.ProcessName } | ConvertTo-Json -Compress
        } elseif ($entries.Count -gt 0) {
            @{ path=''; appId=$entries[0].AppID; name=$entries[0].Name } | ConvertTo-Json -Compress
        } else {
            $candidates = @((Join-Path $env:LOCALAPPDATA 'Programs\Codex\Codex.exe'), (Join-Path $env:LOCALAPPDATA 'Programs\ChatGPT\ChatGPT.exe'), (Join-Path $env:ProgramFiles 'Codex\Codex.exe'))
            $exe = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
            if (-not $exe) { throw 'Client not installed' }
            @{ path=$exe; appId=''; name=[IO.Path]::GetFileNameWithoutExtension($exe) } | ConvertTo-Json -Compress
        }
        exit 0
    }
    if ($Action -eq 'quiescent') {
        if (@(Get-Process | Where-Object { $_.ProcessName -match '^(codex|codex-app-server(?:-.+)?|codex-(?:aarch64|x86_64)-.+)$' }).Count -gt 0) { throw 'Other Codex writers are running' }
        Write-Output 'ok'
        exit 0
    }
    $client = $Target | ConvertFrom-Json
    if ($client.name -notin @('Codex','ChatGPT')) { throw 'Invalid client' }
    $running = @(Get-Process -Name $client.name -ErrorAction SilentlyContinue | Where-Object { (-not $client.path -or $_.Path -eq $client.path) -and $_.MainWindowHandle -ne 0 })
    if ($Action -eq 'stop') {
        if ($running.Count -eq 0 -and @(Get-Process -Name $client.name -ErrorAction SilentlyContinue | Where-Object { -not $client.path -or $_.Path -eq $client.path }).Count -gt 0) { throw 'Client is running without an accessible main window' }
        $all = @(Get-CimInstance Win32_Process)
        $ids = @($running.Id)
        do {
            $children = @($all | Where-Object { $_.ParentProcessId -in $ids -and $_.ProcessId -notin $ids -and $_.Name -notmatch 'crashpad' } | Select-Object -ExpandProperty ProcessId)
            $ids += $children
        } while ($children.Count -gt 0)
        $running | ForEach-Object { if (-not $_.CloseMainWindow()) { throw 'Client refused to quit' } }
        $deadline = [DateTime]::UtcNow.AddSeconds(20)
        while ($ids.Count -gt 0 -and @(Get-Process -Id $ids -ErrorAction SilentlyContinue).Count -gt 0) {
            if ([DateTime]::UtcNow -ge $deadline) { throw 'Client is still running' }
            Start-Sleep -Milliseconds 200
        }
    } else {
        if ($client.appId) { Start-Process -FilePath 'explorer.exe' -ArgumentList ('shell:AppsFolder\' + $client.appId) }
        elseif ($client.path) { Start-Process -FilePath $client.path }
        else { throw 'Missing launch target' }
        $deadline = [DateTime]::UtcNow.AddSeconds(20)
        while (@(Get-Process -Name $client.name -ErrorAction SilentlyContinue | Where-Object { (-not $client.path -or $_.Path -eq $client.path) -and $_.MainWindowHandle -ne 0 }).Count -eq 0) {
            if ([DateTime]::UtcNow -ge $deadline) { throw 'Client did not start' }
            Start-Sleep -Milliseconds 200
        }
    }
    Write-Output 'ok'
    exit 0
} catch {
    Write-Error 'Client operation failed; finish running tasks and close the client before retrying.' -ErrorAction Continue
    exit 1
}
