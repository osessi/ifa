import { z } from 'zod';

export const hardwareInfoSchema = z.object({
  os: z.enum(['macos', 'windows', 'linux']),
  arch: z.enum(['x86_64', 'aarch64']),
  appleSilicon: z.boolean(),
  ramGb: z.number(),
  physicalCores: z.number(),
  gpu: z.enum(['metal', 'cuda', 'vulkan', 'none']),
  vramGb: z.number().nullable(),
  onBattery: z.boolean(),
  cpuBrand: z.string(),
});

export type HardwareInfo = z.infer<typeof hardwareInfoSchema>;
