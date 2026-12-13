param([Parameter(Mandatory=$true)][string]$Executable, [Parameter(Mandatory=$true)][string]$TestRoot, [switch]$Resume, [switch]$VerifyUpdate, [switch]$ProbeOnly)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$exeSource=(Resolve-Path -LiteralPath $Executable).Path
$base=[IO.Path]::GetFullPath($TestRoot)
$install=Join-Path $base 'Установка с EXE'
$local=Join-Path $base 'Local'
$second=Join-Path $base 'Другая папка'
$product='SmartLauncher3.exe'
if (!$Resume -and !$VerifyUpdate) {
    if (Test-Path -LiteralPath $base) { throw 'The acceptance directory must be new.' }
    [void][IO.Directory]::CreateDirectory($install)
    [void][IO.Directory]::CreateDirectory($second)
    Copy-Item -LiteralPath $exeSource -Destination (Join-Path $install $product)
    if (@(Get-ChildItem -LiteralPath $install -Force).Count -ne 1) { throw 'Unexpected installation contents.' }
}
$profileDir=Join-Path $(if($VerifyUpdate){$second}else{$install}) '.smart-launcher-v3'
$journal=Join-Path $profileDir 'events.log'
$profile=Join-Path $profileDir 'settings.json'
function Open-Launcher($file) {
    $psi=New-Object Diagnostics.ProcessStartInfo
    $psi.FileName=$file
    $psi.WorkingDirectory=$base
    $psi.UseShellExecute=$false
    $psi.EnvironmentVariables['LOCALAPPDATA']=$local
    $psi.EnvironmentVariables['PATH']="$env:SystemRoot\System32;$env:SystemRoot"
    $psi.EnvironmentVariables['ProgramFiles']=(Join-Path $base 'Empty Program Files')
    $psi.EnvironmentVariables['PIP_CACHE_DIR']=(Join-Path $env:LOCALAPPDATA 'pip\cache')
    $proc=[Diagnostics.Process]::Start($psi)
    $clock=[Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Milliseconds 100
        $proc.Refresh()
        if ($proc.HasExited -or $clock.Elapsed.TotalSeconds -gt 20) { throw 'GUI did not open' }
    } until ($proc.MainWindowHandle -ne 0)
    return $proc
}
function Click-Button($name,[int]$timeout=30) {
    $clock=[Diagnostics.Stopwatch]::StartNew()
    do {
        $tree=[Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
        $items=$tree.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
        foreach($item in $items) {
            if ($item.Current.Name -like $name -and $item.Current.IsEnabled) {
                $pattern=$null
                if ($item.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern,[ref]$pattern)) {
                    $pattern.Invoke()
                    Write-Host "GUI: $name"
                    return
                }
            }
        }
        Start-Sleep -Milliseconds 250
    } while ($clock.Elapsed.TotalSeconds -lt $timeout)
    $labels=($items | ForEach-Object {$_.Current.Name} | Where-Object {$_}) -join ' | '
    throw "Button not found: $name. Window: $labels"
}
function Wait-Event($pattern,[int]$seconds=1800) {
    $clock=[Diagnostics.Stopwatch]::StartNew()
    do {
        if ($proc.HasExited) { throw 'Launcher exited unexpectedly' }
        if(Test-Path -LiteralPath $journal){
            $lines=@(Get-Content -Encoding UTF8 -LiteralPath $journal | Select-Object -Skip $script:offset)
            if($lines -match $pattern){ $script:offset+= $lines.Count;return }
            if($lines -match 'exit code:|превышен|истекло время|контрольная сумма|error sending|error decoding|Недоступен:|os error|Отказано|не является|Не удается'){
                if(!$script:usedMirror -and $pattern -eq 'Установка · Готово' -and ($lines -match 'No matching distribution|connection|connect to|timed out')) {
                    $script:offset+=$lines.Count
                    Click-Button 'Обзор'
                    Click-Button 'Повторить через зеркало PyPI Tencent' 10
                    $script:usedMirror=$true
                    continue
                }
                throw (($lines -join ' ') | ForEach-Object {$_.Substring([Math]::Max(0,$_.Length-1200))})
            }
        }
        Start-Sleep -Seconds 1
    } while($clock.Elapsed.TotalSeconds -lt $seconds)
    throw "Timed out: $pattern"
}
function Close-Launcher {
    if (!$proc.HasExited) {
        [void]$proc.CloseMainWindow()
        if (!$proc.WaitForExit(12000)){ $proc.Kill();throw 'Launcher failed to close' }
    }
}
$script:offset=0
if (Test-Path $journal){$script:offset=@(Get-Content -LiteralPath $journal).Count}
if ($VerifyUpdate) {
    $moved=Join-Path $second $product
    if((Get-FileHash $moved).Hash -ne (Get-FileHash $exeSource).Hash){throw 'Wrong executable in relocation fixture'}
    if((git -C $install remote get-url origin) -ne 'https://github.com/Comfy-Org/ComfyUI.git'){throw 'Only the disposable official checkout can be used'}
    if((git -C $install status --porcelain --untracked-files=no)){throw 'Checkout has local changes'}
    $target=(git -C $install rev-parse HEAD).Trim()
    git -C $install switch --detach --no-overwrite-ignore HEAD~1
    if($LASTEXITCODE -ne 0){throw 'Failed to prepare previous revision'}
    $proc=Open-Launcher $moved
    try {
        Click-Button 'Проверить обновления'
        Wait-Event 'Проверка обновлений · Доступно' 650
        Click-Button 'Обновить до v*'
        Wait-Event 'Обновление · Готово' 650
        if((git -C $install rev-parse HEAD).Trim() -ne $target){throw 'Unexpected updated revision'}
        Click-Button 'Проверить обновления'
        Wait-Event 'Проверка обновлений · Установлена' 650
    } finally { Close-Launcher }
    Write-Host "PASS: confirmed update through the shipped GUI to $target"
    return
}
$proc=Open-Launcher (Join-Path $install $product)
try {
    if (!(Test-Path -LiteralPath $profile)) {
        Click-Button 'Обзор'
        Click-Button 'Установить'
        if ($ProbeOnly){
            Wait-Event 'Установка · Требуется установить' 30
            if (@(Get-ChildItem -LiteralPath $install -Force | Where-Object Name -ne '.smart-launcher-v3').Count -ne 1){throw 'Installer wrote into destination before confirmation'}
            Write-Host 'PASS: shipping EXE accepted its own directory, reported missing components, and waited for confirmation.'
            return
        }
        if (!(Test-Path (Join-Path $local 'ComfyUI-Runtimes\CPython-3.13.17-x64\tools\python.exe'))) {
            Click-Button 'Установить * и продолжить' 30
        }
        Wait-Event 'Установка · Готово'
    }
    $saved=Get-Content -Encoding UTF8 -Raw -LiteralPath $profile | ConvertFrom-Json
    if ($saved.root -ne '.'){throw 'Expected portable root relative to the launcher'}
    if (!$saved.manager_enabled){throw 'New installation did not enable official Manager'}
    Click-Button 'Обзор'
    Click-Button 'Запустить'
    $probe=[Diagnostics.Stopwatch]::StartNew()
    do {
        try { $manager=Invoke-WebRequest -UseBasicParsing "http://127.0.0.1:$($saved.port)/v2/manager/version" -TimeoutSec 2 }
        catch { Start-Sleep -Milliseconds 500 }
        if($probe.Elapsed.TotalSeconds -gt 300){throw 'Manager endpoint unavailable on new installation'}
    } until($manager.StatusCode -eq 200)
    Write-Host "PASS Manager enabled by default on new installation: $($manager.Content)"
    Click-Button 'Остановить' 320
    Wait-Event 'Сервер · Остановлен' 30
} finally { Close-Launcher }
Move-Item -LiteralPath (Join-Path $install $product) -Destination (Join-Path $second $product)
$saved.root=$install
[IO.File]::WriteAllText($profile,($saved | ConvertTo-Json))
$nextProfile=Join-Path $second '.smart-launcher-v3'
Move-Item -LiteralPath $profileDir -Destination $nextProfile
$journal=Join-Path $nextProfile 'events.log'
$proc=Open-Launcher (Join-Path $second $product)
try {
    Click-Button 'Подключить'
    Wait-Event 'Подключение · Готово' 100
    Click-Button 'Проверить обновления'
    Wait-Event 'Проверка обновлений · (Установлена|Доступно)' 650
} finally { Close-Launcher }
Write-Host 'PASS: empty folder with only the EXE, managed components, real installation, ready server, stop, launcher relocation, attach and update check.'
