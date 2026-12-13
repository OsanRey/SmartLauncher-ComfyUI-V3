param([string]$Executable, [string]$TestRoot,[string]$Helpers=(Join-Path $PSScriptRoot 'revision.ps1'))
$helpers=Get-Content -Raw -Encoding UTF8 $Helpers
$helpers=$helpers.Substring(0,$helpers.IndexOf('$first=$null;')).Replace('param([string]$Executable, [string]$TestRoot)','')
. ([scriptblock]::Create($helpers))
$ErrorActionPreference='Stop'
$env:PIP_TIMEOUT='6'
$env:PIP_RETRIES='0'
$env:PIP_RESUME_RETRIES='0'
$env:PIP_NO_CACHE_DIR='1'
$proc=$null
$socket=$null
$listener=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
$listener.Start()
$port=$listener.LocalEndpoint.Port
function Status($pattern){
    return @(Nodes $proc | Where-Object {$_.Current.Name -match $pattern})[0]
}
function Receive-Request{
    Until {$listener.Pending()} 30
    $connection=$listener.AcceptTcpClient()
    $connection.ReceiveTimeout=5000
    $buffer=[byte[]]::new(8192)
    if($connection.GetStream().Read($buffer,0,$buffer.Length) -le 0){throw 'Missing download request'}
    return $connection
}
try{
    Git $origin @('init','-b','main')
    [IO.File]::WriteAllText((Join-Path $origin 'main.py'),'print("fixture")')
    [IO.File]::WriteAllText((Join-Path $origin 'requirements.txt'),"fixture @ http://127.0.0.1:$port/fixture-1-py3-none-any.whl")
    [void][IO.Directory]::CreateDirectory((Join-Path $origin 'comfy'))
    [IO.File]::WriteAllText((Join-Path $origin 'comfy\fixture.txt'),'fixture')
    Git $origin @('add','.')
    Git $origin @('commit','-m','progress fixture')
    & python -I -m venv (Join-Path $origin 'venv')
    if($LASTEXITCODE -ne 0){throw 'venv failed'}
    SetProfile $one $origin 18431
    $proc=Open $one
    Click $proc 'Настройки'
    Click $proc 'Восстановить зависимости'
    $socket=Receive-Request
    Until { $null -ne (Status 'Установка зависимостей из requirements.txt') }
    Until { $null -ne (Status '^Выполняется$') }
    if(Status ' % '){throw 'Unexpected percentage before HTTP headers'}
    $stream=$socket.GetStream()
    $headers=[Text.Encoding]::ASCII.GetBytes("HTTP/1.1 200 OK" + [char]13 + [char]10 + "Content-Type: application/octet-stream" + [char]13 + [char]10 + "Content-Length: 16777216" + [char]13 + [char]10 + "Connection: close" + [char]13 + [char]10 + [char]13 + [char]10)
    $stream.Write($headers,0,$headers.Length)
    $chunk=[byte[]]::new(512KB)
    $seen=[Collections.Generic.HashSet[string]]::new()
    $watch=[Diagnostics.Stopwatch]::StartNew()
    for($i=0;$i -lt 24;$i++){
        $stream.Write($chunk,0,$chunk.Length)
        Start-Sleep -Milliseconds 750
        $node=Status '\d+ %.*[КМ]иБ/с.*осталось'
        if($node){[void]$seen.Add($node.Current.Name)}
        if($i -eq 7){Click $proc 'Консоль'}
        if($i -eq 16){Click $proc 'События'}
    }
    if($seen.Count -lt 3){throw ('Missing measured speed and changing percentage: '+($seen -join '; '))}
    if($watch.Elapsed.TotalSeconds -lt 15){throw 'Long-running test did not reach minimum elapsed time'}
    Write-Host "PASS refreshed $($seen.Count) measured values in $([int]$watch.Elapsed.TotalSeconds) s while switching tabs"
    $seen | Select-Object -First 3 | ForEach-Object { Write-Host $_ }
    Click $proc 'Отменить'
    Until {(Get-Content -LiteralPath (Journal $one) -Encoding UTF8) -match 'Восстановление · Операция отменена'}
    if(Test-Path -LiteralPath (Join-Path $origin '.git\smart-launcher-transaction')){throw 'Cancellation did not close the transaction'}
    $socket.Dispose();$socket=$null
    if(Status ' % '){throw 'Progress remained visible after cancellation'}
    Click $proc 'Настройки'
    Click $proc 'Восстановить зависимости'
    $socket=Receive-Request
    $stream=$socket.GetStream()
    $stream.Write($headers,0,$headers.Length)
    $stream.Write($chunk,0,$chunk.Length)
    $socket.Client.LingerState=[Net.Sockets.LingerOption]::new($true,0)
    $socket.Dispose();$socket=$null
    Until {(Get-Content -LiteralPath (Journal $one) -Encoding UTF8) -match 'Восстановление · .*exit code:'} 30
    Until {$null -ne (Status 'Восстановление · Ошибка')}
    if(Test-Path -LiteralPath (Join-Path $origin '.git\smart-launcher-transaction')){throw 'Network failure did not close the transaction'}
    if(Status ' % '){throw 'Progress remained visible after error'}
    Write-Host 'PASS HTTP reset produced terminal error and cleared previous progress'
} finally {
    if($socket){$socket.Dispose()}
    $listener.Stop()
    Close $proc
}
