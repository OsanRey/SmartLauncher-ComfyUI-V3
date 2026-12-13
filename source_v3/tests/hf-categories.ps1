# Interactive Windows desktop, public Hugging Face repository, isolated profile.
param([string]$Executable = "$PSScriptRoot\..\..\release_v3\SmartLauncher3.exe")
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
$helpers = Get-Content -Raw -Encoding utf8 "$PSScriptRoot/revision.ps1"
. ([scriptblock]::Create($helpers.Substring($helpers.IndexOf('function Until'), $helpers.IndexOf('$first=$null;') - $helpers.IndexOf('function Until'))))
$helpers = Get-Content -Raw -Encoding utf8 "$PSScriptRoot/models.ps1"
. ([scriptblock]::Create($helpers.Substring($helpers.IndexOf('function Field'), $helpers.IndexOf('function Assert-Destination') - $helpers.IndexOf('function Field'))))
. ([scriptblock]::Create($helpers.Substring($helpers.IndexOf('function Close-TestWindow'), $helpers.IndexOf('function Receive') - $helpers.IndexOf('function Close-TestWindow'))))
$base = (New-Item -ItemType Directory ("$PSScriptRoot\..\acceptance\hf-categories-" + [guid]::NewGuid())).FullName
$root = (New-Item -ItemType Directory "$base/ComfyUI").FullName
$null = New-Item -ItemType Directory "$root/comfy"
$null = New-Item -ItemType File -Path "$root/main.py","$root/requirements.txt"
Copy-Item -LiteralPath $Executable -Destination "$base/SmartLauncher3.exe"
SetProfile $base $root 18565
$repo = 'hf-internal-testing/tiny-stable-diffusion-pipe'
function Select-Option($box, $pattern) {
    $value = $box.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
    $box.SetFocus()
    foreach ($key in @('{UP}','{DOWN}')) {
        for ($i=0; $i -lt 100; $i++) {
            $before = $value.Current.Value
            if ($before -like $pattern) {return}
            [Windows.Forms.SendKeys]::SendWait($key)
            Start-Sleep -Milliseconds 80
            if ($before -eq $value.Current.Value) {break}
        }
    }
    throw "Could not select $pattern (current: $($value.Current.Value))"
}
function Select-File($name, $expected) {
    Select-Option $boxes[0] "$name · *"
    Until { $categories.Current.Value -eq $expected } 5
    Write-Output "$name -> $expected"
}
try {
    Open-TestWindow
    Click $proc 'Модели'
    (Field 'Ссылка на модель').GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue("https://huggingface.co/$repo")
    Click $proc 'Проверить ссылку'
    Until {@(Nodes $proc | Where-Object {$_.Current.Name -eq 'В очередь' -and $_.Current.IsEnabled}).Count}
    $boxes = @(Nodes $proc | Where-Object {$_.Current.ControlType -eq [Windows.Automation.ControlType]::ComboBox})
    $categories = $boxes[1].GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
    Select-File 'unet/config.json' 'Diffusion Model'
    Select-Option $boxes[1] 'ControlNet'
    Select-File 'text_encoder/config.json' 'Text Encoder'
    Select-File 'model_index.json' 'Checkpoint'
    Select-File 'vae/config.json' 'VAE'
    Select-Option $boxes[1] 'LoRA'
    Click $proc 'В очередь'
    Until {Test-Path -LiteralPath "$root/models/loras/config.json"}
    $job = @(Get-Content -Raw -LiteralPath "$base/.smart-launcher-v3/model-queue.json" | ConvertFrom-Json)[0]
    if ($job.file.label -ne 'vae/config.json' -or $job.file.category -ne 'vae') {throw 'Wrong source file or suggestion'}
    Write-Output 'PASS manual LoRA destination for the selected VAE file'
} finally {
    Close-TestWindow
}
