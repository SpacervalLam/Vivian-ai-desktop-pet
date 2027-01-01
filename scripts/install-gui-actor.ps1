# Optional offline Windows visual grounding for Vivian. Requires uv and curl.exe.
[CmdletBinding()]
param([switch]$Cpu)
$ErrorActionPreference = 'Stop'
$revision = '8f87b366d004425a9823502553e2097c71116ece'
$root = Join-Path $env:LOCALAPPDATA 'Vivian\vision\gui-actor-2b'
$runtime = Join-Path $root 'runtime'
$python = Join-Path $runtime 'Scripts\python.exe'
$weights = Join-Path $root $revision
$base = "https://huggingface.co/microsoft/GUI-Actor-2B-Qwen2-VL/resolve/$revision"
$files = [ordered]@{
    'added_tokens.json' = '485982fbca98dd8bf990425c870c97159ff27f5aa5394ea7c75e25d461c7842d'
    'chat_template.json' = '94174d7176c52a7192f96fc34eb2cf23c7c2059d63cdbfadca1586ba89731fb7'
    'config.json' = '9257be0c7c2905e7c073f1e488815f4d707535db8ab3c5f5b38c6e790a0b2da4'
    'generation_config.json' = 'e7da972e1e717370381c36eecc02319affb659798b25c6b9fef74d7f8938d4cd'
    'merges.txt' = '8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5'
    'preprocessor_config.json' = '513a895f4d02f1d630218a522187abf10b3a336dae4e4b3ebe51a091744bb10e'
    'special_tokens_map.json' = '7c677c00f2792dc30d2a0dc450f936cf226c30d3b86d309d9293e9e391f3c850'
    'tokenizer_config.json' = 'ac7851bf5d6a7cdf324a9bd5e96eae93e4ccf9838eb9589e769450fabc1bbfb5'
    'tokenizer.json' = '9ca6580f6054f3fd7a7bd12c9a6319757c8e6f1106844b6fc595aebca7e9c9dd'
    'vocab.json' = 'ca10d7e9fb3ed18575dd1e277a2579c16d108e32f27439684afa0e10b1440910'
    'model.safetensors' = '63c798ba4fe73c9a92c4d15fa58ca9739774d83bfcd7911d5d2c58310fbd9146'
}

New-Item -ItemType Directory -Force -Path $weights | Out-Null
if (!(Test-Path -LiteralPath $python -PathType Leaf)) {
    uv venv --python 3.11 $runtime
    if ($LASTEXITCODE) { throw 'Failed to create the Python 3.11 environment' }
}
$backend = if ($Cpu) { 'cpu' } else { 'cu128' }
uv pip install --python $python --index-url https://pypi.org/simple 'transformers==4.57.6' 'safetensors==0.8.0' 'pillow>=11' 'numpy<2.4'
if ($LASTEXITCODE) { throw 'Failed to install the vision processor' }
# pip extracts the large Windows wheels directly into the isolated environment.
# This avoids uv cache directory renames while CUDA libraries are being scanned.
uv pip install --python $python --index-url https://pypi.org/simple pip
if ($LASTEXITCODE) { throw 'Failed to install pip in the isolated environment' }
& $python -I -m pip install --disable-pip-version-check --index-url https://pypi.org/simple --extra-index-url "https://download.pytorch.org/whl/$backend" "torch==2.8.0+$backend" "torchvision==0.23.0+$backend"
if ($LASTEXITCODE) { throw 'Failed to install PyTorch' }
& $python -I -c "import torch, torchvision; from transformers import Qwen2VLModel; print('CUDA available', torch.cuda.is_available())"
if ($LASTEXITCODE) { throw 'Vision runtime failed its import check' }

foreach ($name in $files.Keys) {
    $dest = Join-Path $weights $name
    Write-Host "Verifying $name"
    if ((Test-Path -LiteralPath $dest -PathType Leaf) -and
        (Get-FileHash -Algorithm SHA256 -LiteralPath $dest).Hash -eq $files[$name]) { continue }
    $temp = "$dest.partial"
    curl.exe -fsSL --retry 4 --retry-delay 2 -C - -o $temp "$base/$name"
    if ($LASTEXITCODE) { throw "Download of $name failed. Run again to resume." }
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $temp).Hash -ne $files[$name]) {
        Remove-Item -LiteralPath $temp
        throw "SHA256 mismatch for $name"
    }
    Move-Item -Force -LiteralPath $temp -Destination $dest
}
Write-Host "Verified GUI-Actor-2B at $weights"
