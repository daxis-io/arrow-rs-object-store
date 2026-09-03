import { execFileSync } from "node:child_process";
import { realpathSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const DENIED_PACKAGES = new Set([
  "aws-lc-rs",
  "cc",
  "ring",
  "rustls",
  "native-tls",
  "openssl",
  "hyper",
  "hyper-util",
  "tokio",
  "mio",
  "socket2",
  "tempfile",
  "walkdir",
  "nix",
  "windows-sys",
  "windows-targets",
]);

export function assertNoDeniedPackages(tree, denied = DENIED_PACKAGES) {
  for (const line of tree.split("\n")) {
    const packageName = line.trim().split(/\s+/, 1)[0];
    if (denied.has(packageName)) {
      throw new Error(`native dependency present in production WASM closure: ${packageName}`);
    }
  }
}

function verify() {
  const browserDir = dirname(fileURLToPath(import.meta.url));
  const consumerDir = resolve(browserDir, "..");
  const candidateDir = realpathSync(resolve(consumerDir, "../.."));
  const manifest = resolve(consumerDir, "Cargo.toml");
  const cargo = (args) =>
    execFileSync("cargo", ["+1.97.0", ...args], { encoding: "utf8" });

  const metadata = JSON.parse(
    cargo(["metadata", "--manifest-path", manifest, "--locked", "--format-version", "1"]),
  );
  const objectStore = metadata.packages.filter((pkg) => pkg.name === "object_store");
  if (objectStore.length !== 1 || objectStore[0].version !== "0.14.1") {
    throw new Error(`expected exactly object_store 0.14.1, got ${JSON.stringify(objectStore)}`);
  }
  const source = objectStore[0].source;
  if (source !== null || realpathSync(dirname(objectStore[0].manifest_path)) !== candidateDir) {
    throw new Error("object_store must resolve to this candidate worktree only");
  }
  for (const pkg of metadata.packages) {
    if (pkg.source?.startsWith("git+")) {
      throw new Error(`mutable or git dependency is forbidden: ${pkg.name} ${pkg.source}`);
    }
    if (pkg.source === null) {
      const path = realpathSync(dirname(pkg.manifest_path));
      const consumerRoot = realpathSync(consumerDir);
      if (path !== candidateDir && path !== consumerRoot && !path.startsWith(`${consumerRoot}/`)) {
        throw new Error(`local path escapes candidate worktree: ${pkg.name} at ${path}`);
      }
    }
  }

  const tree = cargo([
    "tree",
    "--manifest-path",
    manifest,
    "--target",
    "wasm32-unknown-unknown",
    "--edges",
    "normal,build",
    "--locked",
    "--prefix",
    "none",
  ]);
  assertNoDeniedPackages(tree);
  process.stdout.write("object_store 0.14.1 browser dependency policy passed\n");
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  verify();
}
