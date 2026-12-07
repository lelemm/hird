import os from "node:os";
import path from "node:path";

export function defaultHome(env: NodeJS.ProcessEnv = process.env): string {
  return path.resolve(env.HIRD_HOME ?? path.join(os.homedir(), ".hird"));
}
