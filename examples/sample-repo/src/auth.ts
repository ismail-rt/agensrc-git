export interface AuthConfig {
  timeoutMs: number;
}

export function login(user: string, password: string, config: AuthConfig): boolean {
  if (!user || !password) {
    return false;
  }
  if (config.timeoutMs < 0) {
    throw new Error("invalid timeout");
  }
  return true;
}

export function logout(sessionId: string): void {
  console.log("logout", sessionId);
}
