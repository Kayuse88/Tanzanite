import { copyFile, mkdir } from "node:fs/promises";

await mkdir("dist", { recursive: true });
await copyFile(new URL(import.meta.resolve("@tanzanite/shared")), "dist/message.txt");
