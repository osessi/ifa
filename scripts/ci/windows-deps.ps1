# Build tools for the Windows CI job: CMake (whisper.cpp) and LLVM (bindgen's libclang).
# The runner image usually has both; install with Chocolatey only when one is missing.
$ErrorActionPreference = 'Stop'

if (-not (Get-Command cmake -ErrorAction SilentlyContinue)) {
  choco install cmake --installargs 'ADD_CMAKE_TO_PATH=System' -y --no-progress
  Add-Content $env:GITHUB_PATH 'C:\Program Files\CMake\bin'
}

$llvm = 'C:\Program Files\LLVM\bin'
if (-not (Test-Path (Join-Path $llvm 'libclang.dll'))) {
  choco install llvm -y --no-progress
}
Add-Content $env:GITHUB_ENV "LIBCLANG_PATH=$llvm"
