param(
    [string]$HubRoot = (Join-Path $PSScriptRoot '../..'),
    [string]$RuntimeZip,
    [string]$OutputDirectory = (Join-Path $PSScriptRoot 'dist'),
    [string]$Notes = 'Первый выпуск Thod3D для ThodHUB. Редактирование сеток, корпус с крышкой и локальный ассистент.'
)
$ErrorActionPreference = 'Stop'
$repo = 'ThodProd/Thod3D'
$target = 'x86_64-pc-windows-gnu'
$runtimeTag = 'b12606'
$runtimeSha = '425eeb2a94a9600dadf369a7c9c7dd0141948921efc0fa9ec7872970fffc845d'
$runtimeName = "llama-$runtimeTag-bin-win-cpu-x64.zip"
$root = $PSScriptRoot
$work = Join-Path $root 'target/thodhub'
New-Item -ItemType Directory -Path $work -Force | Out-Null
$manifest = Join-Path $root 'hub/manifest.json'
$m = Get-Content -Raw -LiteralPath $manifest | ConvertFrom-Json
$cargo = Get-Command cargo -ErrorAction SilentlyContinue
if ($cargo) { $cargoPath = $cargo.Source }
else { $cargoPath = Join-Path $env:USERPROFILE '.cargo/bin/cargo.exe' }
Push-Location $root
try {
    $meta = & $cargoPath metadata --no-deps --locked --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -or $meta.packages[0].version -ne $m.version) { throw 'Версии Cargo и manifest.json должны совпадать' }
    & $cargoPath build --locked --release --target $target
    if ($LASTEXITCODE) { throw 'Сборка Thod3D завершилась ошибкой' }
} finally { Pop-Location }
if (-not $RuntimeZip) {
    $RuntimeZip = Join-Path $work $runtimeName
    if (-not (Test-Path -LiteralPath $RuntimeZip)) {
        $url = "https://github.com/ggml-org/llama.cpp/releases/download/$runtimeTag/$runtimeName"
        Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile "$RuntimeZip.part"
        Move-Item -LiteralPath "$RuntimeZip.part" -Destination $RuntimeZip
    }
}
if ((Get-FileHash -LiteralPath $RuntimeZip -Algorithm SHA256).Hash -ne $runtimeSha) { throw 'Неверная контрольная сумма llama.cpp' }
$stage = Join-Path $work ([guid]::NewGuid())
$runtime = Join-Path $stage 'app/llama'
New-Item -ItemType Directory -Path $runtime -Force | Out-Null
$unpack = Join-Path $work "llama-$([guid]::NewGuid())"
Expand-Archive -LiteralPath $RuntimeZip -DestinationPath $unpack
$server = Get-ChildItem -LiteralPath $unpack -Recurse -Filter 'llama-server.exe' | Select-Object -First 1
if (-not $server) { throw 'В архиве отсутствует llama-server.exe' }
$files = @('llama-server.exe','llama-server-impl.dll','llama.dll','llama-common.dll','mtmd.dll','ggml.dll','ggml-base.dll',
    'ggml-cpu-*.dll','libomp.dll','LICENSE-LLVM-OpenMP')
foreach ($file in $files) {
    $matches = Get-ChildItem -LiteralPath $server.DirectoryName -Filter $file
    if (-not $matches) { throw "В архиве отсутствует $file" }
    $matches | Copy-Item -Destination $runtime
}
Copy-Item -LiteralPath (Join-Path $root 'assets/LICENSE-llama.cpp') -Destination $runtime
foreach ($name in @('msvcp140.dll','vcruntime140.dll','vcruntime140_1.dll')) {
    $crt = Join-Path ([Environment]::SystemDirectory) $name
    if ((Get-AuthenticodeSignature -LiteralPath $crt).Status -ne 'Valid') {
        throw "Требуется подписанный Microsoft Visual C++ Redistributable x64: $name"
    }
    Copy-Item -LiteralPath $crt -Destination $runtime
}
Copy-Item -LiteralPath $manifest -Destination $stage
Copy-Item -LiteralPath (Join-Path $meta.target_directory "$target/release/thod3d.exe") -Destination (Join-Path $stage 'app')
$loader = Get-ChildItem -LiteralPath (Join-Path $meta.target_directory "$target/release/build") -Recurse -File -Filter 'WebView2Loader.dll' |
    Where-Object { $_.Directory.Name -eq 'x64' -and $_.FullName -match '[/\\]webview2-com-sys[-/\\]' } |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $loader) { throw 'В сборке отсутствует WebView2Loader.dll для окна маркета' }
Copy-Item -LiteralPath $loader.FullName -Destination (Join-Path $stage 'app')
$thumbnailDll = Join-Path $stage 'app/Thod3DThumbnail.dll'
& (Get-Command g++).Source -std=c++17 -O2 -shared -static-libgcc -static-libstdc++ -o $thumbnailDll (Join-Path $root 'shell_thumbnail.cpp') -lole32 -lshell32 -luuid -lgdi32
if ($LASTEXITCODE -or -not (Test-Path -LiteralPath $thumbnailDll)) { throw 'Не удалось собрать миниатюры Проводника' }
# MinGW builds Manifold with libstdc++ and libgcc. Copy only the runtime dependencies
# of the built executable and their dependencies.
$gcc = (Get-Command gcc).Source
$search = Split-Path $gcc -Parent
$inspect = (Get-Command objdump).Source
$visit = [Collections.Generic.Queue[string]]::new()
$visit.Enqueue((Join-Path $stage 'app/thod3d.exe'))
$visit.Enqueue($thumbnailDll)
$names = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
while ($visit.Count -gt 0) {
    $image = $visit.Dequeue()
    $imports = & $inspect -p $image | Select-String 'DLL Name: (.+\.dll)'
    if ($LASTEXITCODE) { throw "Не удалось проверить зависимости $image" }
    foreach ($line in $imports) {
        $name = $line.Matches[0].Groups[1].Value.Trim()
        if ($name -notmatch '^lib(gcc_s|stdc\+\+|winpthread|ssp|atomic|gomp).*\.dll$' -or -not $names.Add($name)) { continue }
        $found = Join-Path $search $name
        if (-not (Test-Path -LiteralPath $found)) { $found = & $gcc "-print-file-name=$name" }
        if (-not (Test-Path -LiteralPath $found)) { throw "Отсутствует библиотека $name" }
        $dest = Join-Path $stage "app/$name"
        Copy-Item -LiteralPath $found -Destination $dest
        $visit.Enqueue($dest)
    }
}
& (Join-Path $HubRoot 'scripts/package-module.ps1') -PackageDirectory $stage -Repository $repo -OutputDirectory $OutputDirectory -Notes $Notes
