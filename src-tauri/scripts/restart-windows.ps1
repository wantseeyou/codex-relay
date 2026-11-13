$ErrorActionPreference = 'Stop'
try {
    $entry = Get-StartApps | Where-Object { $_.Name -match '^(Codex|ChatGPT)$' } | Sort-Object @{Expression={if ($_.Name -eq 'Codex') {0} else {1}}} | Select-Object -First 1
    $name = if ($entry) { $entry.Name } else { 'Codex' }
    $running = @(Get-Process -Name $name -ErrorAction SilentlyContinue)
    $exe = $running | Where-Object { $_.Path } | Select-Object -First 1 -ExpandProperty Path
    if (-not $entry -and -not $exe) {
        $candidates = @((Join-Path $env:LOCALAPPDATA 'Programs\Codex\Codex.exe'), (Join-Path $env:LOCALAPPDATA 'Programs\ChatGPT\ChatGPT.exe'), (Join-Path $env:ProgramFiles 'Codex\Codex.exe'))
        $exe = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
        if ($exe) { $name = [IO.Path]::GetFileNameWithoutExtension($exe); $running = @(Get-Process -Name $name -ErrorAction SilentlyContinue) }
    }
    if (-not $entry -and -not $exe) { throw 'Client not installed' }
    $running | Where-Object { $_.MainWindowHandle -ne 0 } | ForEach-Object { [void]$_.CloseMainWindow() }
    if ($running.Count -gt 0) { Wait-Process -Id $running.Id -Timeout 20 -ErrorAction Stop }
    if ($entry -and $entry.AppID -match '!') { Start-Process -FilePath 'explorer.exe' -ArgumentList ('shell:AppsFolder\' + $entry.AppID) }
    elseif ($exe) { Start-Process -FilePath $exe }
    elseif ($entry) { Start-Process -FilePath 'explorer.exe' -ArgumentList ('shell:AppsFolder\' + $entry.AppID) }
    exit 0
} catch {
    Write-Error 'Client restart failed; please close the client manually and retry.' -ErrorAction Continue
    exit 1
}
