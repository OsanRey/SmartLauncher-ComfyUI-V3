param([string]$Executable, [string]$TestRoot)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$exe=(Resolve-Path -LiteralPath $Executable).Path
$base=[IO.Path]::GetFullPath($TestRoot)
if(Test-Path -LiteralPath $base){throw 'Use a new fixture path'}
$one=Join-Path $base 'Экземпляр A'
$two=Join-Path $base 'Экземпляр B'
$moved=Join-Path $base 'Перенесённый B'
$origin=Join-Path $base 'origin'
$install=Join-Path $base 'Comfy fixture'
[void](New-Item -ItemType Directory -Path $one,$two,$origin)
foreach($dir in @($one,$two)){Copy-Item -LiteralPath $exe -Destination (Join-Path $dir 'SmartLauncher3.exe')}
function Git($dir,[string[]]$argv){
    $result=& git.exe -C $dir -c user.name=Acceptance -c user.email=acceptance@localhost @argv
    if($LASTEXITCODE -ne 0){throw "Git failed: $argv"}
    $result
}
function Until([scriptblock]$condition,[int]$seconds=45) {
    $clock=[Diagnostics.Stopwatch]::StartNew()
    do{
        if(& $condition){return}
        Start-Sleep -Milliseconds 100
    }while($clock.Elapsed.TotalSeconds -lt $seconds)
    throw "Timeout: $condition"
}
function Open($dir){
    $p=Start-Process -FilePath (Join-Path $dir 'SmartLauncher3.exe') -WorkingDirectory $base -PassThru
    Until {$p.Refresh();$p.MainWindowHandle -ne 0 -and !$p.HasExited}
    return $p
}
function Close($p){
    if($p -and !$p.HasExited){[void]$p.CloseMainWindow();if(!$p.WaitForExit(8000)){$p.Kill();$p.WaitForExit()}}
}
function Nodes($p){
    $p.Refresh()
    [Windows.Automation.AutomationElement]::FromHandle($p.MainWindowHandle).FindAll(
        [Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
}
function Click($p,$label,$dialogTitle=''){
    $clock=[Diagnostics.Stopwatch]::StartNew()
    do{
        $nodes=if($dialogTitle){
            $windows=[Windows.Automation.AutomationElement]::RootElement.FindAll(
                [Windows.Automation.TreeScope]::Children,[Windows.Automation.Condition]::TrueCondition)
            foreach($window in $windows){
                if($window.Current.ProcessId -eq $p.Id -and $window.Current.Name -eq $dialogTitle){
                    $window.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
                }
            }
        }else{Nodes $p}
        foreach($node in $nodes){
            if($node.Current.Name -like $label -and $node.Current.IsEnabled){
                $pattern=$null
                if($node.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern,[ref]$pattern)){
                    $pattern.Invoke();Write-Host "GUI: $label";return
                }
            }
        }
        Start-Sleep -Milliseconds 200
    }while($clock.Elapsed.TotalSeconds -lt 45)
    throw "Missing button $label"
}
function SetProfile($dir,$root,$port){
    $profile=Join-Path $dir '.smart-launcher-v3'
    [void][IO.Directory]::CreateDirectory($profile)
    [IO.File]::WriteAllText((Join-Path $profile 'settings.json'),(@{root=$root;port=$port;args=@();cuda=$false}|ConvertTo-Json))
}
function Journal($dir){Join-Path $dir '.smart-launcher-v3\events.log'}
$first=$null;$second=$null
try{
    $first=Open $one
    $second=Open $two
    foreach($item in @(@($first,$one),@($second,$two))){
        $p=$item[0];$dir=$item[1]
        Write-Host "Opened $dir"
        Click $p 'Настройки'
        $portField={Nodes $p|Where-Object {$_.Current.Name -eq 'Порт HTTP' -and $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit}|Select-Object -First 1}
        Until {$null -ne (& $portField)}
        $field=& $portField
        $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue('18412')
        Until {Test-Path -LiteralPath (Join-Path $dir '.smart-launcher-v3\settings.json')}
        $cfg=Get-Content -Raw -LiteralPath (Join-Path $dir '.smart-launcher-v3\settings.json') | ConvertFrom-Json
        if($cfg.root -ne '.'){throw 'Expected portable root'}
    }
    Close $first
    Close $second
    Move-Item -LiteralPath $two -Destination $moved
    $second=Open $moved
    Until { !(Test-Path -LiteralPath $two) -and (Test-Path -LiteralPath (Join-Path $moved '.smart-launcher-v3\settings.json')) }
    Close $second
    Write-Host 'PASS simultaneous instances, own folders, move with profile'

    Git $origin @('init','-b','main')
    [IO.File]::WriteAllText((Join-Path $origin 'main.py'),'print("original")')
    [IO.File]::WriteAllText((Join-Path $origin 'requirements.txt'),'')
    [void][IO.Directory]::CreateDirectory((Join-Path $origin 'comfy'))
    [IO.File]::WriteAllText((Join-Path $origin 'comfy\fixture.txt'),'fixture')
    Git $origin @('add','.')
    Git $origin @('commit','-m','baseline')
    $old=Git $origin @('rev-parse','HEAD')
    Git $base @('clone',$origin,$install)
    & python -I -m venv (Join-Path $install 'venv')
    if($LASTEXITCODE -ne 0){throw 'venv failed'}
    foreach($name in 'torch','torchvision','comfyui_frontend_package'){
        Set-Content -Encoding utf8NoBOM "$install/venv/Lib/site-packages/$name.py" '__version__ = "fixture"'
    }
    [IO.File]::WriteAllText((Join-Path $install 'venv\preserved.txt'),'before update')
    $pip=Join-Path $install 'venv/Lib/site-packages/pip/__main__.py'
    $entered=Join-Path $base 'pip-entered'
    $release=Join-Path $base 'pip-release'
    @'
from pathlib import Path
import sys, time
if '--help' in sys.argv:
    print('--progress-bar raw')
    raise SystemExit(0)
if 'check' in sys.argv:
    raise SystemExit(0)
base = Path.cwd().parent
(base / 'pip-entered').touch()
while not (base / 'pip-release').exists():
    time.sleep(0.1)
print('simulated package transfer failure', file=sys.stderr)
raise SystemExit(1)
'@ | Set-Content -LiteralPath $pip -Encoding utf8NoBOM
    [IO.File]::WriteAllText((Join-Path $origin 'main.py'),'print("new")')
    [IO.File]::WriteAllText((Join-Path $origin 'requirements.txt'),"fixture==1")
    Git $origin @('commit','-am','new revision')
    $target=Git $origin @('rev-parse','HEAD')
    SetProfile $one $install 18411
    $first=Open $one
    Click $first 'Система'
    Click $first 'Проверить обновления'
    Click $first 'Обзор'
    Click $first 'Обновить до origin/main*'
    Until { Test-Path -LiteralPath $entered }
    [IO.File]::WriteAllText($release,'')
    Until {(Get-Content -LiteralPath (Journal $one) -Encoding UTF8) -match 'Рабочая версия восстановлена'}
    if((Git $install @('rev-parse','HEAD')) -ne $old){throw 'Rollback failed'}
    if((Get-Content -LiteralPath (Join-Path $install 'venv\preserved.txt') -Raw) -ne 'before update'){throw 'venv changed'}
    Write-Host 'PASS pip failure restored Git and venv'
    Remove-Item -LiteralPath $entered,$release
    Click $first 'Система'
    Click $first 'Проверить обновления'
    Click $first 'Обзор'
    Click $first 'Обновить до origin/main*'
    Until { Test-Path -LiteralPath $entered }
    if((Git $install @('rev-parse','HEAD')) -ne $target){throw 'Wrong phase for process kill'}
    $first.Kill();$first.WaitForExit()
    if(!(Test-Path -LiteralPath (Join-Path $install '.git\smart-launcher-transaction'))){throw 'Missing durable journal'}
    $first=Open $one
    Click $first 'Система'
    Click $first 'Восстановить зависимости'
    Click $first 'Подтвердить' 'Подтверждение обслуживания'
    Until { !(Test-Path -LiteralPath (Join-Path $install '.git\smart-launcher-transaction')) }
    if((Git $install @('rev-parse','HEAD')) -ne $old){throw 'Crash recovery revision mismatch'}
    if((Get-Content -LiteralPath (Join-Path $install 'venv\preserved.txt') -Raw) -ne 'before update'){throw 'Crash recovery venv mismatch'}
    & (Join-Path $install 'venv\Scripts\python.exe') -I (Join-Path $install 'main.py')
    if($LASTEXITCODE -ne 0){throw 'Restored Python environment did not run'}
    Write-Host 'PASS forced termination and explicitly confirmed recovery from durable journal'
}finally{
    Close $first
    Close $second
}
