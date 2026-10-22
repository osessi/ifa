/**
 * Prebuilt node-llama-cpp binary packages bundled per platform (`build.mjs`): the CPU one, plus Vulkan where
 * node-llama-cpp ships it (`gpuBackend` picks it at load time). No Vulkan build exists for linux-arm64.
 */
export const LLAMA_BINARIES = {
  'darwin-arm64': ['@node-llama-cpp/mac-arm64-metal'],
  'darwin-x64': ['@node-llama-cpp/mac-x64'],
  'linux-x64': ['@node-llama-cpp/linux-x64', '@node-llama-cpp/linux-x64-vulkan'],
  'linux-arm64': ['@node-llama-cpp/linux-arm64'],
  'win32-x64': ['@node-llama-cpp/win-x64', '@node-llama-cpp/win-x64-vulkan'],
  'win32-arm64': ['@node-llama-cpp/win-arm64'],
};
