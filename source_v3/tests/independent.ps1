param([Parameter(Mandatory=$true)][string]$Root,[Parameter(Mandatory=$true)][string]$Evidence,[int]$Port=18308)
$ErrorActionPreference='Stop'
$rootPath=(Resolve-Path -LiteralPath $Root).Path
if (Test-Path -LiteralPath (Join-Path $rootPath 'SmartLauncher3.exe')){throw 'Move the test launcher before this check'}
$path=(New-Item -ItemType Directory -Force $Evidence).FullName
$server=$null
$browser=$null
$socket=$null
$originalPath=$env:PATH
function Stop-OwnedTree($proc){
    if($null -ne $proc -and !$proc.HasExited){
        & "$env:SystemRoot\System32\taskkill.exe" /PID $proc.Id /T /F | Out-Null
        [void]$proc.WaitForExit(8000)
    }
}
try {
    $env:PATH="$env:SystemRoot\System32;$env:SystemRoot"
    $listener=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,$Port)
    $listener.Start();$listener.Stop()
    $server=Start-Process -FilePath (Join-Path $rootPath 'venv\Scripts\python.exe') -ArgumentList "-u main.py --cpu --listen 127.0.0.1 --port $Port" -WorkingDirectory $rootPath -WindowStyle Hidden -PassThru -RedirectStandardOutput (Join-Path $path 'server-out.log') -RedirectStandardError (Join-Path $path 'server-err.log')
    $url="http://127.0.0.1:$Port"
    $clock=[Diagnostics.Stopwatch]::StartNew()
    do{
        if($server.HasExited){throw "Independent ComfyUI exited, see $path"}
        $stats=$null
        try{$stats=Invoke-RestMethod "$url/system_stats" -TimeoutSec 2}catch{}
        if($clock.Elapsed.TotalSeconds -gt 300){throw 'ComfyUI startup timeout'}
        Start-Sleep -Milliseconds 250
    }until($stats.system)
    $browserPath=Join-Path ${env:ProgramFiles(x86)} 'Microsoft\Edge\Application\msedge.exe'
    $profile=Join-Path $path ('edge-'+[guid]::NewGuid())
    $browser=Start-Process -FilePath $browserPath -ArgumentList "--headless=new --disable-gpu --no-first-run --disable-extensions --disable-background-networking --remote-debugging-port=0 --user-data-dir=`"$profile`" $url" -WindowStyle Hidden -PassThru
    $clock.Restart()
    $devFile=Join-Path $profile 'DevToolsActivePort'
    while(!(Test-Path -LiteralPath $devFile)){
        if ($browser.HasExited -or $clock.Elapsed.TotalSeconds -gt 30){throw 'Edge did not start'}
        Start-Sleep -Milliseconds 200
    }
    $debugPort=(Get-Content $devFile)[0]
    do{
        $tab=Invoke-RestMethod "http://127.0.0.1:$debugPort/json/list" | ForEach-Object {$_} | Where-Object { $_.type -eq 'page' -and $_.url.StartsWith($url) } | Select-Object -First 1
        if($clock.Elapsed.TotalSeconds -gt 50){throw 'ComfyUI browser tab did not open'}
        Start-Sleep -Milliseconds 200
    }until($tab)
    $socket=[Net.WebSockets.ClientWebSocket]::new()
    $timeout=[Threading.CancellationTokenSource]::new([TimeSpan]::FromSeconds(60))
    $socket.ConnectAsync($tab.webSocketDebuggerUrl,$timeout.Token).GetAwaiter().GetResult()
    $requestId=0
    do{
        $requestId++
        $message=@{id=$requestId;method='Runtime.evaluate';params=@{expression="JSON.stringify({title:document.title,mounted:!!document.querySelector('#vue-app[data-v-app]'),canvas:document.querySelectorAll('canvas').length,children:document.querySelector('#vue-app')?.childElementCount||0})";returnByValue=$true}} | ConvertTo-Json -Depth 4 -Compress
        $bytes=[Text.Encoding]::UTF8.GetBytes($message)
        $socket.SendAsync([ArraySegment[byte]]::new($bytes),[Net.WebSockets.WebSocketMessageType]::Text,$true,$timeout.Token).GetAwaiter().GetResult()
        $buffer=New-Object byte[] 16384
        $msg=$socket.ReceiveAsync([ArraySegment[byte]]::new($buffer),$timeout.Token).GetAwaiter().GetResult()
        $reply=[Text.Encoding]::UTF8.GetString($buffer,0,$msg.Count) | ConvertFrom-Json
        $dom=$reply.result.result.value | ConvertFrom-Json
        if ($dom.mounted -and $dom.children -gt 0 -and $dom.canvas -gt 0){break}
        Start-Sleep -Milliseconds 300
    }while(!$timeout.IsCancellationRequested)
    if (!$dom.mounted -or $dom.children -lt 1 -or $dom.canvas -lt 1){throw 'Frontend canvas did not mount in Edge'}
    [pscustomobject]@{Version=$stats.system.comfyui_version;Browser=$dom.title;Mounted=$dom.mounted;Canvas=$dom.canvas;RootNodes=$dom.children}
}finally{
    if($socket){$socket.Dispose()}
    Stop-OwnedTree $browser
    Stop-OwnedTree $server
    $env:PATH=$originalPath
}
