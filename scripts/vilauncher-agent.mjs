#!/usr/bin/env node
// VILauncher agent tool. Lets an AI agent (Claude Code, opencode, or similar)
// look at the launcher's projects and builds, read failure output, run the
// launcher's own Fix and verify, and turn an agent-written fix into a patch the
// player can review. Plain Node ESM with no dependencies (Node 22 and 24).
//
// Usage:
//   node scripts/vilauncher-agent.mjs <command> [arguments] [--json]
//
// Commands. The read-only ones always work; the changing ones need the flags shown.
//   status                              folders, developer mode, agent access, tools, free space, projects, builds
//   projects                            the projects saved in settings.json (the VIPortLive list is GUI-only)
//   doctor                              developer tools on this PC (git, cargo, rustc, node, cmake, REA, agent CLIs)
//   log <repo> [--entry <name>]         the last job's output (logs\<slug>.log), or one kept log, redacted
//   logs <repo>                         the kept job logs (Developer mode's log history), newest first
//   game-logs <repo> [--tail <n>]       the game's own logs: VIctory's play-*.log and the project's crashes.log
//   patch-status <repo>                 git status and diff stat of repos\<slug>
//   patch-export <repo> --out <file>    write repos\<slug>'s diff (vs the built commit) to a new file
//   report <repo> --out <file>          write a Markdown debug report (build, logs, crashes) to a new file
//   fix <repo> --yes                    run the launcher's Fix and verify (agent access on, --yes)
//   patch-apply <repo> <file> --yes     apply a patch to repos\<slug>, no commit (agent access on, --yes)
//   test <repo> --yes [--clippy]        the project's own cargo test (and clippy -D warnings), as its CI runs them
//   deps [<repo>]                       what builds need on this PC (macOS runner, Linux Vulkan, Windows runtimes),
//                                       and the libraries a build's program links (otool -L / ldd)
//   dev-run <repo> --yes                one start of the build exactly as Play does it, output kept live in a file
//                                       and the command saved as a script (agent access on, --yes, launcher closed)
//   runs <repo>                         the developer runs of a project: their logs and scripts, newest first
//   run-log <repo> [--entry <name>] [--tail <n>]   a developer run's output (the newest by default)
//   harness <repo> --yes [--scenario <name>] [--minutes <n>]
//                                       one test harness run (boot by default) and its verdict; exit 0 pass,
//                                       4 fail, 3 error (harness and agent access on, --yes, launcher closed)
//   harness-list <repo>                 the test harness scenarios a project can run (harness on)
//   harness-results <repo> [--last <n>] the newest test harness verdicts (harness on)
//   cli <args...>                       the launcher's own command line (VILauncher cli), passed through
//   help                                this list and the safety rules
//
// Run from the launcher's agent kit (<workspace>\agent\, written in Developer mode), the tool finds
// the launcher's program in kit.json beside it; from a source checkout, in src-tauri\target.
//
// Agent access is the setting "AI agent access" in the launcher. It is stored as
// "agent_access": true in the launcher's settings.json (%APPDATA%\VILauncher on
// Windows, ~/Library/Application Support/VILauncher on macOS, $XDG_DATA_HOME/VILauncher
// or ~/.local/share/VILauncher on Linux). Missing or false means off.
// The launcher's own state is read from there; this tool never writes it.
//
// Typical flow: status -> log -> change the code on a branch in repos\<slug> ->
// patch-export -> patch-apply --yes -> fix --yes -> status again.
//
// Safety rules:
// - Never deletes anything. patch-export never overwrites a file.
// - Never writes data\ and never reads saves. The one read there: game-logs and report read
//   files named exactly crashes.log, one folder below the project's data folder.
//   Never reads cache\ or the game files.
// - Never prints secrets, environment values, or home-folder paths: those become <private>.
// - Never runs a shell or a command taken from arguments. It only runs git, cargo (test and
//   clippy) and --version checks with fixed arguments, and the launcher's own --fix command.
// - Changing commands (fix, patch-apply, test) are recorded in <workspace>\logs\agent-actions.log.
// - Never commits, pushes, or changes git config. git apply touches the working tree only.
// - Changing commands (fix, patch-apply) print a warning that the agent's change runs on
//   the player's PC and is the player's responsibility. They need agent access AND --yes.
// - patch-apply refuses: paths outside repos\<slug>, .git paths, symlinks, submodules,
//   binary changes, non-git diffs, and files over 2 MB. It runs git apply --check first.
// - fix refuses while the launcher is running (it may hold the files). It runs the launcher's
//   --fix command from src-tauri/target/release/VILauncher-Plus(.exe), or the debug build if no
//   release build exists. The launcher's --fix refuses too unless agent access is on and no
//   window runs.
//
// Exit codes: 0 ok, 1 refused (agent access off, --yes missing, unsafe patch, launcher running),
// 2 usage error, 3 failure (missing clone or build, git or launcher failed).

import { execFile, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { appendFile, mkdir, readFile, readdir, stat, statfs, writeFile } from "node:fs/promises";
import { homedir, userInfo } from "node:os";
import { dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

// 4: a test harness run whose verdict is fail (harness).
const EXIT = { ok: 0, refused: 1, usage: 2, failure: 3, verdictFail: 4 };
const FOLDER = "VILauncher Plus";
const WINDOWS = process.platform === "win32";
const MACOS = process.platform === "darwin";
const EXE_NAME = WINDOWS ? "VILauncher-Plus.exe" : "VILauncher-Plus";
// The launcher's folders as the status line names them: never the real home-folder path.
const DEFAULT_SETTINGS_LABEL = WINDOWS
  ? `%APPDATA%\\${FOLDER}`
  : MACOS
    ? `~/Library/Application Support/${FOLDER}`
    : `$XDG_DATA_HOME/${FOLDER}`;
const DEFAULT_WORKSPACE_LABEL = WINDOWS ? `%LOCALAPPDATA%\\${FOLDER}` : DEFAULT_SETTINGS_LABEL;
// Also the name the victory program has on this system.
const VICTORY = WINDOWS ? "victory.exe" : "victory";
const MAX_PATCH_BYTES = 2 * 1024 * 1024;
const COMMIT = /^[0-9a-f]{7,40}$/;
const OWNER_NAME = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;
const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "..");
const LOG_NAME = /^[A-Za-z0-9_.-]+\.log$/;
const DEFAULT_TAIL = 400;
const WARNING =
  "Warning: an agent's change runs on the player's PC, on their own projects. The player is responsible for it. Review the patch before running it.";

class CliError extends Error {
  constructor(kind, message) {
    super(message);
    this.kind = kind;
  }
}
const usage = (message) => new CliError("usage", message);
const refused = (message) => new CliError("refused", message);
const failure = (message) => new CliError("failure", message);

// ---------- redaction ----------

// Values that must never be printed: the player's name and folders on this PC.
function privateStrings(extra = []) {
  const names = ["USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP", "USERNAME", "USER"];
  const values = names.map((name) => process.env[name]);
  try {
    values.push(homedir(), userInfo().username);
  } catch {
    // no user info on this system: the env values above still apply
  }
  values.push(...extra);
  const out = new Set();
  for (const value of values) {
    const text = String(value ?? "").trim();
    if (text.length < 3) continue;
    out.add(text.replace(/\//g, "\\"));
    out.add(text.replace(/\\/g, "/"));
  }
  return [...out].sort((a, b) => b.length - a.length);
}

const GENERIC_HOME = [/[A-Za-z]:[\\/]+Users[\\/]+[^\\/\s"'<>|]+/gi, /\/(?:home|Users)\/[^/\s"']+/g];

function redact(text, extra = []) {
  let out = String(text);
  for (const secret of privateStrings(extra)) out = out.split(secret).join("<private>");
  for (const pattern of GENERIC_HOME) out = out.replace(pattern, "<private>");
  return out;
}

// ---------- launcher folders and settings ----------

function launcherFolders() {
  // Off Windows one folder holds settings and data, as brand.rs data_base() has it.
  if (!WINDOWS) {
    const base = MACOS
      ? join(homedir(), "Library", "Application Support", FOLDER)
      : join(process.env.XDG_DATA_HOME || join(homedir(), ".local", "share"), FOLDER);
    return { roaming: base, local: base, settings: join(base, "settings.json") };
  }
  const roaming = process.env.APPDATA ? join(process.env.APPDATA, FOLDER) : null;
  const local = process.env.LOCALAPPDATA ? join(process.env.LOCALAPPDATA, FOLDER) : null;
  return { roaming, local, settings: roaming ? join(roaming, "settings.json") : null };
}

async function exists(path) {
  if (!path) return false;
  try {
    await stat(path);
    return true;
  } catch {
    return false;
  }
}

async function isDir(path) {
  try {
    return (await stat(path)).isDirectory();
  } catch {
    return false;
  }
}

async function isFile(path) {
  try {
    return (await stat(path)).isFile();
  } catch {
    return false;
  }
}

async function listDirs(path) {
  try {
    const entries = await readdir(path, { withFileTypes: true });
    return entries.filter((entry) => entry.isDirectory()).map((entry) => entry.name);
  } catch {
    return [];
  }
}

// Reads only the fields this tool needs. Other settings (including env values) are never read into output.
async function loadSettings(folders) {
  const result = { found: false, error: null, agentAccess: false, developer: false, logHistory: false, installDir: "", savesDir: "", custom: [], selected: null };
  if (!folders.settings || !(await isFile(folders.settings))) return result;
  result.found = true;
  let data;
  try {
    data = JSON.parse(await readFile(folders.settings, "utf8"));
  } catch {
    result.error = "settings.json is not valid JSON";
    return result;
  }
  if (!data || typeof data !== "object") {
    result.error = "settings.json is not an object";
    return result;
  }
  result.agentAccess = data.agent_access === true;
  result.harnessOn = data.harness_on === true;
  // Agent access from before Developer mode existed counts as Developer mode on (launcher.rs Saved::developer).
  result.developer = data.developer_mode === true || result.agentAccess;
  result.logHistory = result.developer && data.keep_log_history === true;
  result.installDir = typeof data.install_dir === "string" ? data.install_dir.trim() : "";
  result.savesDir = typeof data.saves_dir === "string" ? data.saves_dir.trim() : "";
  result.custom = Array.isArray(data.custom)
    ? data.custom
        .filter((p) => p && typeof p.repo === "string" && p.repo)
        .map((p) => ({ repo: p.repo, name: typeof p.name === "string" ? p.name : "" }))
    : [];
  result.selected = typeof data.selected === "string" && data.selected ? data.selected : null;
  return result;
}

// The workspace is settings.install_dir when set, else %LOCALAPPDATA%\VILauncher.
function workspaceOf(settings, folders) {
  if (settings.installDir) return { path: settings.installDir, kind: "custom" };
  if (folders.local) return { path: folders.local, kind: "default" };
  return null;
}

function requireWorkspace(settings, folders) {
  const ws = workspaceOf(settings, folders);
  if (!ws) throw failure("the launcher folder is unknown: its settings folder could not be read");
  return ws;
}

async function requireWorkspaceDir(settings, folders) {
  const ws = requireWorkspace(settings, folders);
  if (!(await isDir(ws.path))) throw failure("no launcher data yet: the launcher folder does not exist");
  return ws.path;
}

// ---------- repos ----------

function checkRepo(repo) {
  if (typeof repo !== "string" || !repo) throw usage("give a repo as owner/name or a git URL");
  if (repo.includes("://")) return repo;
  if (!OWNER_NAME.test(repo)) throw usage("a repo is owner/name, using letters, digits, - _ and .");
  const [owner, name] = repo.split("/");
  if ([owner, name].some((part) => part === "." || part === "..")) throw usage("a repo is owner/name");
  return repo;
}

// Same as launcher.rs slug(): owner_name, or git-<hash> for a URL.
function slugOf(repo) {
  if (repo.includes("://")) {
    return "git-" + createHash("sha256").update(repo).digest("hex").slice(0, 32);
  }
  return repo.replace(/\//g, "_");
}

function layoutOf(wsPath, slug) {
  return {
    repoDir: join(wsPath, "repos", slug),
    targetDir: join(wsPath, "target", slug),
    previousDir: join(wsPath, "previous", slug),
  };
}

async function requireClone(repo, slug, repoDir) {
  if (!(await exists(join(repoDir, ".git")))) {
    throw failure(`no clone of ${repo} in repos/${slug} yet. Install or build the project in the launcher first.`);
  }
}

function git(args, cwd) {
  return new Promise((done) => {
    execFile(
      "git",
      ["--no-pager", ...args],
      { cwd, windowsHide: true, maxBuffer: 256 * 1024 * 1024 },
      (error, stdout, stderr) => {
        done({ ok: !error, stdout: String(stdout), stderr: String(stderr), missing: error?.code === "ENOENT" });
      },
    );
  });
}

function onPath(name) {
  const finder = process.platform === "win32" ? "where" : "which";
  return new Promise((done) => {
    execFile(finder, [name], { windowsHide: true }, (error) => done(!error));
  });
}

async function readBuilt(targetDir) {
  try {
    const text = (await readFile(join(targetDir, "built-from.txt"), "utf8")).trim();
    return text ? text.split(/\s/)[0].slice(0, 64) : null;
  } catch {
    return null;
  }
}

// Mirrors launcher.rs detect_build_profile(): players always get the release build, even when
// the project also has a `diag` profile (VIctory-NVIDIA does), so its program is under release.
async function readCargoProfile(_repoDir) {
  return "release";
}

// Mirrors launcher.rs project_installed(): the recorded Rust install, else the victory program under the profile.
async function isInstalled(repoDir, targetDir) {
  const rustFile = join(targetDir, "mandyhub-rust.json");
  if (await isFile(rustFile)) {
    try {
      const install = JSON.parse(await readFile(rustFile, "utf8"));
      if (!install.executable) return true;
      return isFile(resolve(targetDir, String(install.executable)));
    } catch {
      // unreadable record: fall through to the victory.exe check
    }
  }
  const profile = await readCargoProfile(repoDir);
  if (await isFile(join(targetDir, profile, VICTORY))) return true;
  // A build made on the other system still counts as installed.
  return isFile(join(targetDir, profile, WINDOWS ? "victory" : "victory.exe"));
}

async function projectStatus(wsPath, entry) {
  const { repoDir, targetDir, previousDir } = layoutOf(wsPath, entry.slug);
  const clone = await exists(join(repoDir, ".git"));
  let head = null;
  if (clone) {
    const result = await git(["rev-parse", "--short", "HEAD"], repoDir);
    if (result.ok) head = result.stdout.trim();
  }
  return {
    repo: entry.repo,
    slug: entry.slug,
    source: entry.sources.join("+"),
    clone,
    head,
    installed: await isInstalled(repoDir, targetDir),
    built_from: await readBuilt(targetDir),
    previous: await isDir(previousDir),
  };
}

// Saved projects, then folders under repos\ and target\ that no saved project names.
async function knownRepos(settings, wsPath) {
  const bySlug = new Map();
  const add = (repo, source) => {
    const slug = slugOf(repo);
    const entry = bySlug.get(slug) ?? { repo, slug, sources: [] };
    if (!entry.sources.includes(source)) entry.sources.push(source);
    bySlug.set(slug, entry);
  };
  for (const p of settings.custom) add(p.repo, "custom");
  if (settings.selected) add(settings.selected, "selected");
  if (wsPath) {
    const folders = new Set([...(await listDirs(join(wsPath, "repos"))), ...(await listDirs(join(wsPath, "target")))]);
    for (const slug of folders) {
      if (!bySlug.has(slug)) bySlug.set(slug, { repo: null, slug, sources: ["folder"] });
    }
  }
  return [...bySlug.values()];
}

async function freeGiB(path) {
  let current = path;
  while (current && !(await exists(current))) {
    const parent = dirname(current);
    if (parent === current) return null;
    current = parent;
  }
  if (!current) return null;
  try {
    const info = await statfs(current);
    return Math.round((Number(info.bavail) * Number(info.bsize)) / 1024 ** 3 * 10) / 10;
  } catch {
    return null;
  }
}

function isInside(parent, child) {
  const rel = relative(resolve(parent), resolve(child));
  return rel === "" || (rel !== ".." && !rel.startsWith(".." + sep) && !isAbsolute(rel));
}

// ---------- agent access ----------

function accessProblem(settings) {
  if (settings.error) return `settings.json could not be read (${settings.error}), so agent access counts as off`;
  if (!settings.agentAccess) {
    return "agent access is off. Ask the player to turn on 'AI agent access' in VILauncher Settings. Nothing was changed.";
  }
  return null;
}

function requireChange(settings, flags, what) {
  const problem = accessProblem(settings);
  if (problem) throw refused(problem);
  if (!flags.yes) throw refused(`${what} changes files on the player's PC. Add --yes to run it.`);
}

// ---------- commands ----------

async function cmdStatus() {
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  const ws = workspaceOf(settings, folders);
  const wsExists = ws ? await isDir(ws.path) : false;
  const repos = await knownRepos(settings, wsExists ? ws.path : null);
  const projects = [];
  for (const entry of repos) {
    projects.push(wsExists ? await projectStatus(ws.path, entry) : { repo: entry.repo, slug: entry.slug, source: entry.sources.join("+"), clone: false, head: null, installed: false, built_from: null, previous: false });
  }
  const accessOn = accessProblem(settings) === null;
  const data = {
    ok: true,
    settings_file: !settings.found ? "missing" : settings.error ? "unreadable" : "found",
    workspace: { kind: ws ? ws.kind : null, found: wsExists },
    developer_mode: settings.developer,
    log_history: settings.logHistory,
    agent_access: accessOn,
    tools: { git: await onPath("git"), cargo: await onPath("cargo") },
    free_disk_gib: ws && wsExists ? await freeGiB(ws.path) : null,
    projects,
    notes: [
      "The VIPortLive project list is fetched by the GUI only. Only saved and selected projects, and folders on disk, are listed here.",
      "installed follows the launcher's own rule for a top-level Cargo.toml. Nested Cargo workspaces may differ.",
    ],
  };
  const lines = [
    "VILauncher agent status",
    `Settings:       ${join(DEFAULT_SETTINGS_LABEL, "settings.json")}  ${data.settings_file}`,
    `Install folder: ${ws ? (ws.kind === "custom" ? "custom folder set in Settings" : DEFAULT_WORKSPACE_LABEL) : "unknown"}  ${wsExists ? "found" : "missing"}`,
    `Developer mode: ${settings.developer ? "on" : "off"}${settings.logHistory ? " (log history kept)" : ""}`,
    `Agent access:   ${accessOn ? "on" : "off (fix, patch-apply and test are refused)"}`,
    `Tools:          git ${data.tools.git ? "found" : "not found"}, cargo ${data.tools.cargo ? "found" : "not found"}`,
    `Free space:     ${data.free_disk_gib === null ? "unknown" : `${data.free_disk_gib} GiB on the launcher's drive`}`,
    "Projects:",
  ];
  if (projects.length === 0) lines.push("  none saved or on disk");
  for (const p of projects) {
    const name = p.repo ?? `(folder only, slug ${p.slug})`;
    lines.push(
      `  ${name}  slug ${p.slug}  installed ${p.installed ? "yes" : "no"}  built ${p.built_from ?? "none"}  previous ${p.previous ? "yes" : "no"}  clone ${p.clone ? `yes, HEAD ${p.head ?? "unknown"}` : "no"}`,
    );
  }
  if (settings.error) lines.push(`Note: ${settings.error}.`);
  for (const note of data.notes) lines.push(`Note: ${note}`);
  return { data: redactData(data), lines };
}

async function cmdProjects() {
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  const projects = [];
  for (const p of settings.custom) {
    projects.push({ repo: p.repo, name: p.name, source: settings.selected === p.repo ? "custom+selected" : "custom" });
  }
  if (settings.selected && !settings.custom.some((p) => p.repo === settings.selected)) {
    projects.push({ repo: settings.selected, name: "", source: "selected" });
  }
  const notes = [
    "The VIPortLive project list is fetched by the GUI only. This command does not fetch it: open the launcher to see that list.",
  ];
  if (!settings.found) notes.push("No settings.json yet, so no saved projects.");
  if (settings.error) notes.push(`settings.json could not be read: ${settings.error}.`);
  const lines = projects.length
    ? projects.map((p) => `${p.repo}${p.name ? `  (${p.name})` : ""}  ${p.source}`)
    : ["No saved projects."];
  for (const note of notes) lines.push(`Note: ${note}`);
  return { data: redactData({ ok: true, projects, notes }), lines };
}

// The launcher writes the last job's output to <workspace>\logs\<slug>.log when the job ends
// (overwritten by each job, at most 2000 lines). This tool reads only that file, never data\.
async function cmdLog(args, flags) {
  const repo = checkRepo(args[0]);
  const slug = slugOf(repo);
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  const ws = workspaceOf(settings, folders);
  if (flags.entry) {
    if (!LOG_NAME.test(flags.entry)) throw usage("--entry takes a log's name as the logs command lists it");
    const { dir } = await historyOf(requireWorkspace(settings, folders).path, slug);
    const file = join(dir, flags.entry);
    if (!(await isFile(file))) throw failure(`no kept log named ${flags.entry} for ${repo}. Run: logs ${repo}`);
    const text = redact(await readFile(file, "utf8"));
    return { data: redactData({ ok: true, repo, found: true, entry: flags.entry, log: text }), lines: [`Kept log ${flags.entry} for ${repo}:`, ...text.split(/\r?\n/)] };
  }
  const file = ws ? join(ws.path, "logs", `${slug}.log`) : null;
  if (!file || !(await isFile(file))) {
    const message = `No log for ${repo} yet. The launcher writes logs\\${slug}.log when a job (Install, Update, Play, Fix and verify) ends. Run the job in the launcher first.`;
    return { data: redactData({ ok: true, repo, found: false, log: null }), lines: [message] };
  }
  const text = redact(await readFile(file, "utf8"));
  const data = { ok: true, repo, found: true, log: text };
  return { data: redactData(data), lines: [`Last job output for ${repo} (logs\\${slug}.log):`, ...text.split(/\r?\n/)] };
}

async function cmdPatchStatus(args) {
  const repo = checkRepo(args[0]);
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  const wsPath = await requireWorkspaceDir(settings, folders);
  const slug = slugOf(repo);
  const { repoDir, targetDir } = layoutOf(wsPath, slug);
  await requireClone(repo, slug, repoDir);

  const branch = (await git(["rev-parse", "--abbrev-ref", "HEAD"], repoDir)).stdout.trim();
  const head = (await git(["rev-parse", "--short", "HEAD"], repoDir)).stdout.trim();
  const built = await readBuilt(targetDir);
  let sinceBuild = null;
  if (built && COMMIT.test(built)) {
    const count = await git(["rev-list", "--count", `${built}..HEAD`], repoDir);
    if (count.ok) sinceBuild = Number(count.stdout.trim());
  }
  const status = (await git(["status", "--porcelain=v1", "--branch"], repoDir)).stdout.split(/\r?\n/).filter(Boolean);
  const diffStat = (await git(["diff", "--stat", "--no-ext-diff", "--no-textconv", "--no-color"], repoDir)).stdout.trim();
  const warning =
    "A launcher Update hard-resets this folder and would discard uncommitted changes. Run patch-export first to keep them.";
  const data = { ok: true, repo, slug, branch, head, built_from: built, commits_since_build: sinceBuild, status, diff_stat: diffStat, warning };
  const lines = [
    `${repo}  branch ${branch}  HEAD ${head}  built ${built ?? "none recorded"}${sinceBuild === null ? "" : `  (${sinceBuild} commit${sinceBuild === 1 ? "" : "s"} since build)`}`,
    ...(status.length ? status : ["Working tree clean."]),
    ...(diffStat ? ["", diffStat] : []),
    "",
    `Warning: ${warning}`,
  ];
  return { data: redactData(data), lines };
}

async function cmdPatchExport(args, flags) {
  const repo = checkRepo(args[0]);
  if (!flags.out) throw usage("patch-export needs --out <file>, a new file outside the launcher folder");
  const outPath = resolve(flags.out);
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  const wsPath = await requireWorkspaceDir(settings, folders);
  const slug = slugOf(repo);
  const { repoDir, targetDir } = layoutOf(wsPath, slug);
  await requireClone(repo, slug, repoDir);

  if (isInside(wsPath, outPath)) throw refused("write the patch outside the launcher folder (its data\\ holds the saves)");
  if (isInside(repoDir, outPath)) throw refused("write the patch outside repos\\ so it is not part of the repo");
  if (await exists(outPath)) throw refused("that file already exists. Choose a new name: nothing is overwritten");
  if (!(await isDir(resolve(outPath, "..")))) throw failure("the folder for --out does not exist");

  let base = "HEAD";
  let note = "no built commit recorded, so the diff is against HEAD";
  const built = await readBuilt(targetDir);
  if (built && COMMIT.test(built)) {
    const check = await git(["cat-file", "-e", `${built}^{commit}`], repoDir);
    if (check.ok) {
      base = built;
      note = `diff against the built commit ${built.slice(0, 12)}`;
    } else {
      note = "the built commit is not in the clone, so the diff is against HEAD";
    }
  }
  const diff = await git(["diff", "--no-ext-diff", "--no-textconv", "--no-color", base], repoDir);
  if (!diff.ok) throw failure(`git diff failed: ${diff.stderr.trim()}`);
  const untracked = (await git(["ls-files", "--others", "--exclude-standard"], repoDir)).stdout.split(/\r?\n/).filter(Boolean);
  const notes = [note];
  if (untracked.length) notes.push(`${untracked.length} new file(s) are untracked and are not in the patch. Stage them, or commit them, to include them.`);
  if (!diff.stdout.trim()) {
    return { data: { ok: true, written: false, base, notes }, lines: ["No changes against the base. No file written.", ...notes] };
  }
  try {
    await writeFile(outPath, diff.stdout, { encoding: "utf8", flag: "wx" });
  } catch (error) {
    if (error.code === "EEXIST") throw refused("that file already exists. Choose a new name: nothing is overwritten");
    throw failure(`could not write the patch: ${error.message}`);
  }
  const bytes = Buffer.byteLength(diff.stdout, "utf8");
  if (bytes > MAX_PATCH_BYTES) notes.push("The patch is over 2 MB, so patch-apply will refuse it.");
  const files = (diff.stdout.match(/^diff --git /gm) ?? []).length;
  const data = { ok: true, written: true, file: outPath, base, files, bytes, notes };
  const lines = [
    `Wrote ${files} file change(s), ${bytes} bytes, to ${outPath}`,
    ...notes,
    "Next: patch-apply on the player's PC needs agent access on and --yes.",
  ];
  return { data: redactData(data), lines };
}

// Refuses any patch that can reach outside repos\<slug> or change what git apply cannot review.
function checkPatch(text) {
  const refuse = (why) => {
    throw refused(`patch refused: ${why}`);
  };
  const safePath = (p) => {
    if (!p || p.includes("\\") || p.includes(":") || p.includes("\0")) return false;
    if (p.startsWith("/") || isAbsolute(p)) return false;
    return p.split("/").every((part) => {
      if (part === "" || part === "." || part === "..") return false;
      if (part.toLowerCase() === ".git") return false;
      return !/^(con|prn|aux|nul|com\d|lpt\d)(\..*)?$/i.test(part);
    });
  };
  const files = new Set();
  const checkPathValue = (p) => {
    if (!safePath(p)) refuse(`it touches a path outside the repo or a reserved path: ${JSON.stringify(p)}`);
    files.add(p);
  };
  let inHeader = false;
  let headers = 0;
  for (const line of text.split(/\r?\n/)) {
    if (line.startsWith("diff --git ")) {
      inHeader = true;
      headers += 1;
      const rest = line.slice("diff --git ".length);
      if (rest.startsWith('"')) refuse("quoted file names are not supported");
      const match = /^a\/(.+) b\/(.+)$/.exec(rest);
      if (!match) refuse("a diff header is not in git's a/ b/ form");
      checkPathValue(match[1]);
      checkPathValue(match[2]);
      continue;
    }
    if (line.startsWith("@@")) {
      inHeader = false;
      continue;
    }
    if (/^(GIT binary patch|Binary files )/.test(line)) refuse("binary changes are not allowed; export text changes only");
    if (!inHeader) continue;
    if (/^(old|new|deleted file|new file) mode (120000|160000)/.test(line) || /^(old|new) mode 160000/.test(line)) {
      refuse("symbolic links and submodules are not allowed");
    }
    if (/^(---|\+\+\+) /.test(line)) {
      const raw = line.slice(4).split("\t")[0];
      if (raw === "/dev/null") continue;
      if (raw.startsWith('"')) refuse("quoted file names are not supported");
      if (!/^[ab]\//.test(raw)) refuse("a file header is not in git's a/ b/ form");
      checkPathValue(raw.slice(2));
      continue;
    }
    const move = /^(rename|copy) (from|to) (.+)$/.exec(line);
    if (move) {
      if (move[3].startsWith('"')) refuse("quoted file names are not supported");
      checkPathValue(move[3]);
    }
  }
  if (headers === 0) refuse("only git diffs (from git diff) are accepted, with diff --git headers");
  return [...files];
}

async function cmdPatchApply(args, flags) {
  const repo = checkRepo(args[0]);
  if (!args[1]) throw usage("patch-apply needs <repo> <file> --yes");
  const patchPath = resolve(args[1]);
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  console.error(WARNING);
  requireChange(settings, flags, "patch-apply");
  const wsPath = await requireWorkspaceDir(settings, folders);
  const slug = slugOf(repo);
  const { repoDir } = layoutOf(wsPath, slug);
  await requireClone(repo, slug, repoDir);

  let size;
  try {
    const info = await stat(patchPath);
    if (!info.isFile()) throw new Error("not a file");
    size = info.size;
  } catch {
    throw failure("the patch file was not found");
  }
  if (size > MAX_PATCH_BYTES) throw refused("the patch is larger than 2 MB");
  const text = await readFile(patchPath, "utf8");
  if (text.includes("\0")) throw refused("the file is not a text patch");
  const files = checkPatch(text);

  const check = await git(["apply", "--check", patchPath], repoDir);
  if (!check.ok) throw failure(`the patch does not apply (git apply --check): ${check.stderr.trim()}`);
  const applied = await git(["apply", patchPath], repoDir);
  if (!applied.ok) throw failure(`git apply failed: ${applied.stderr.trim()}`);
  const status = (await git(["status", "--porcelain=v1"], repoDir)).stdout.split(/\r?\n/).filter(Boolean);
  await audit(wsPath, `patch-apply ${repo}: ${files.length} file(s)`);
  const next = `node scripts/vilauncher-agent.mjs fix ${repo} --yes`;
  const data = { ok: true, applied: true, committed: false, files, status, next };
  const lines = [
    `Applied the patch to repos/${slug} (working tree only, not committed, not pushed).`,
    ...files.map((f) => `  ${f}`),
    `Next: ${next}`,
  ];
  return { data: redactData(data), lines };
}

async function cmdFix(args, flags, emit) {
  const repo = checkRepo(args[0]);
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  console.error(WARNING);
  requireChange(settings, flags, "fix");
  const exe = await launcherExe();
  if (!exe) {
    throw failure(`the launcher's program was not found. Run this tool from the launcher's agent kit (Settings > Developer), or build it with cargo build --release in src-tauri (src-tauri/target/release/${EXE_NAME})`);
  }
  const running = await launcherRunning();
  if (running) throw refused("VILauncher is running. Close it first: it may hold the files Fix needs.");

  const ws = workspaceOf(settings, folders);
  const extra = ws ? [ws.path] : [];
  const log = [];
  let stage = null;
  const output = await new Promise((done, reject) => {
    const child = spawn(exe, ["--fix", repo], { windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
    const onLine = (raw) => {
      const line = redact(raw, extra);
      if (line.startsWith("STAGE: ")) stage = line.slice("STAGE: ".length);
      log.push(line);
      emit(line);
    };
    const splitters = [lineSplitter(onLine), lineSplitter(onLine)];
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk) => splitters[0].push(chunk));
    child.stderr.on("data", (chunk) => splitters[1].push(chunk));
    child.on("error", () => reject(failure("could not start the launcher's --fix")));
    child.on("close", (code) => {
      splitters.forEach((s) => s.end());
      done(code);
    });
  });
  const failed = output !== 0 || (stage !== null && /fail/i.test(stage));
  if (ws) await audit(ws.path, `fix ${repo}: ${failed ? "failed" : "ok"} (${stage ?? "no stage"})`);
  const data = { ok: !failed, repo, stage, exit_code: output, log };
  if (failed) {
    const why = output !== 0 ? `the launcher exited with code ${output}` : `the launcher reported: ${stage}`;
    throw failureWith(why, data);
  }
  return { data, lines: [`Fix finished. Stage: ${stage ?? "not reported"}`, "Next: status, or log for the output."] };
}

// The launcher's program: kit.json beside this tool (the agent kit the launcher writes in
// Developer mode), else a build in this source checkout (release, then debug).
async function launcherExe() {
  try {
    const kit = JSON.parse(await readFile(join(HERE, "kit.json"), "utf8"));
    if (typeof kit.launcher === "string" && kit.launcher && (await isFile(kit.launcher))) return kit.launcher;
  } catch {
    // no kit here: a source checkout
  }
  for (const profile of ["release", "debug"]) {
    const exe = join(ROOT, "src-tauri", "target", profile, EXE_NAME);
    if (await isFile(exe)) return exe;
  }
  return null;
}

// One line per changing command in <workspace>\logs\agent-actions.log, so the player sees what agents did.
async function audit(wsPath, line) {
  try {
    const dir = join(wsPath, "logs");
    await mkdir(dir, { recursive: true });
    await appendFile(join(dir, "agent-actions.log"), `${new Date().toISOString()} ${redact(line)}\n`, "utf8");
  } catch {
    // a record that cannot be written never stops the command
  }
}

function tailLines(text, count) {
  const lines = String(text).split(/\r?\n/);
  if (lines.length && lines[lines.length - 1] === "") lines.pop();
  return lines.slice(-count);
}

function tailOf(flags) {
  if (flags.tail === null) return DEFAULT_TAIL;
  const n = Number(flags.tail);
  if (!Number.isInteger(n) || n < 1 || n > 20000) throw usage("--tail takes a whole number from 1 to 20000");
  return n;
}

async function filesIn(dir, pattern) {
  try {
    const entries = await readdir(dir, { withFileTypes: true });
    return entries.filter((e) => e.isFile() && pattern.test(e.name)).map((e) => e.name);
  } catch {
    return [];
  }
}

// The kept job logs of a project (logs\history\<slug>\, written in Developer mode), newest first.
async function historyOf(wsPath, slug) {
  const dir = join(wsPath, "logs", "history", slug.replace(/[^A-Za-z0-9_.-]/g, "_"));
  const names = (await filesIn(dir, LOG_NAME)).sort().reverse();
  const entries = [];
  for (const name of names) {
    const info = await stat(join(dir, name));
    entries.push({ name, bytes: info.size });
  }
  return { dir, entries };
}

async function cmdLogs(args) {
  const repo = checkRepo(args[0]);
  const slug = slugOf(repo);
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  const wsPath = await requireWorkspaceDir(settings, folders);
  const { entries } = await historyOf(wsPath, slug);
  const notes = [];
  if (!settings.logHistory) notes.push("Log history is off: turn on 'Keep every job's log' in Settings > Developer to keep one log per job.");
  const data = { ok: true, repo, history_on: settings.logHistory, logs: entries, notes };
  const lines = entries.length
    ? [`Kept logs for ${repo} (newest first). Read one with: log ${repo} --entry <name>`, ...entries.map((e) => `  ${e.name}  ${e.bytes} bytes`)]
    : [`No kept logs for ${repo}.`];
  for (const note of notes) lines.push(`Note: ${note}`);
  return { data: redactData(data), lines };
}

// VIctory's own play logs (%LOCALAPPDATA%\victory\logs\play-*.log, shared by every VIctory build on
// the PC) and the project's crashes.log files (<data>\<title id>\crashes.log). Read-only.
async function gameLogs(wsPath, settings, slug, tail) {
  const found = [];
  const notes = [];
  if (WINDOWS && process.env.LOCALAPPDATA) {
    const dir = join(process.env.LOCALAPPDATA, "victory", "logs");
    const plays = (await filesIn(dir, /^play-.*\.log$/)).sort();
    if (plays.length) {
      const newest = plays[plays.length - 1];
      found.push({ kind: "play", name: newest, lines: tailLines(redact(await readFile(join(dir, newest), "utf8")), tail) });
      notes.push("VIctory's play logs are shared by every VIctory build on this PC: the newest may come from another project.");
    }
  } else {
    notes.push("VIctory's own play logs are looked for on Windows only (on a Mac they are inside the runner's bottle).");
  }
  const dataDir = settings.savesDir || join(wsPath, "data", slug);
  for (const sub of await listDirs(dataDir)) {
    const file = join(dataDir, sub, "crashes.log");
    if (await isFile(file)) {
      found.push({ kind: "crashes", name: `${sub}/crashes.log`, lines: tailLines(redact(await readFile(file, "utf8")), tail) });
    }
  }
  if (!found.length) notes.push("No game logs found. Play the build once, or turn on Diagnostics builds in Settings > Developer for more output.");
  return { found, notes };
}

async function cmdGameLogs(args, flags) {
  const repo = checkRepo(args[0]);
  const slug = slugOf(repo);
  const tail = tailOf(flags);
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  const wsPath = await requireWorkspaceDir(settings, folders);
  const { found, notes } = await gameLogs(wsPath, settings, slug, tail);
  const lines = [];
  for (const f of found) lines.push(`== ${f.kind}: ${f.name} (last ${f.lines.length} lines)`, ...f.lines, "");
  for (const note of notes) lines.push(`Note: ${note}`);
  return { data: redactData({ ok: true, repo, logs: found, notes }), lines };
}

// --version of each developer tool. Shims (.cmd on Windows) are only looked for on the PATH:
// Node cannot start them without a shell, and this tool never starts a shell.
const DOCTOR_TOOLS = [
  { name: "git", version: true, why: "clones and patches" },
  { name: "cargo", version: true, why: "builds VIctory projects" },
  { name: "rustc", version: true, why: "the Rust compiler" },
  { name: "rustup", version: true, why: "the pinned toolchains (rust-toolchain.toml)" },
  { name: "node", version: true, why: "runs this tool and the MCP server" },
  { name: "cmake", version: true, why: "C and C++ projects" },
  { name: "python", version: true, why: "project scripts (faultbook.py and the like)" },
  { name: "rea", version: false, why: "REA, reverse engineering for agents (optional): npx rea-agents setup" },
  { name: "claude", version: false, why: "Claude Code" },
  { name: "codex", version: false, why: "Codex CLI" },
  { name: "gemini", version: false, why: "Gemini CLI" },
  { name: "renderdoccmd", version: false, why: "RenderDoc captures (optional)" },
];

function versionOf(name) {
  return new Promise((done) => {
    execFile(name, ["--version"], { windowsHide: true, timeout: 15000 }, (error, stdout) => {
      done(error ? null : String(stdout).split(/\r?\n/)[0].trim().slice(0, 120));
    });
  });
}

async function cmdDoctor() {
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  const tools = [];
  for (const tool of DOCTOR_TOOLS) {
    const found = await onPath(tool.name);
    const version = found && tool.version ? await versionOf(tool.name) : null;
    tools.push({ name: tool.name, found, version, why: tool.why });
  }
  const exe = await launcherExe();
  const data = {
    ok: true,
    developer_mode: settings.developer,
    agent_access: accessProblem(settings) === null,
    log_history: settings.logHistory,
    launcher_program: exe ? "found" : "missing",
    tools,
  };
  const lines = [
    "VILauncher developer doctor",
    `Developer mode: ${data.developer_mode ? "on" : "off"}   Agent access: ${data.agent_access ? "on" : "off"}   Log history: ${data.log_history ? "on" : "off"}`,
    `Launcher program for fix: ${data.launcher_program}`,
    "Tools:",
    ...tools.map((t) => `  ${t.name.padEnd(13)} ${t.found ? (t.version ?? "found") : "not found"}  (${t.why})`),
  ];
  return { data: redactData(data), lines };
}

// The project's own tests, the way VIctory-based CIs run them: cargo test --workspace (and clippy -D warnings).
async function cmdTest(args, flags, emit) {
  const repo = checkRepo(args[0]);
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  console.error(WARNING);
  requireChange(settings, flags, "test");
  const wsPath = await requireWorkspaceDir(settings, folders);
  const slug = slugOf(repo);
  const { repoDir } = layoutOf(wsPath, slug);
  await requireClone(repo, slug, repoDir);
  if (!(await isFile(join(repoDir, "Cargo.toml")))) throw failure(`repos/${slug} has no top-level Cargo.toml: test runs Cargo projects only`);
  const locked = (await isFile(join(repoDir, "Cargo.lock"))) ? ["--locked"] : [];
  // A separate target folder, so a test build never touches the build the launcher plays.
  const targetDir = join(wsPath, "target", `${slug}-test`);
  const steps = [];
  if (flags.clippy) steps.push(["clippy", "--workspace", ...locked, "--target-dir", targetDir, "--", "-D", "warnings"]);
  steps.push(["test", "--workspace", ...locked, "--target-dir", targetDir]);
  const log = [];
  let code = 0;
  for (const step of steps) {
    emit(`> cargo ${step[0]}`);
    log.push(`> cargo ${step[0]}`);
    code = await new Promise((done) => {
      const child = spawn("cargo", step, { cwd: repoDir, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
      const onLine = (raw) => {
        const line = redact(raw, [wsPath]);
        log.push(line);
        emit(line);
      };
      const splitters = [lineSplitter(onLine), lineSplitter(onLine)];
      child.stdout.setEncoding("utf8");
      child.stderr.setEncoding("utf8");
      child.stdout.on("data", (c) => splitters[0].push(c));
      child.stderr.on("data", (c) => splitters[1].push(c));
      child.on("error", () => done(-1));
      child.on("close", (c) => {
        splitters.forEach((s) => s.end());
        done(c ?? -1);
      });
    });
    if (code !== 0) break;
  }
  try {
    const dir = join(wsPath, "logs", "agent");
    await mkdir(dir, { recursive: true });
    await writeFile(join(dir, `${slug}-test.log`), log.join("\n") + "\n", "utf8");
  } catch {
    // the output was streamed already
  }
  await audit(wsPath, `test ${repo}${flags.clippy ? " --clippy" : ""}: ${code === 0 ? "passed" : `failed (exit ${code})`}`);
  const data = { ok: code === 0, repo, exit_code: code, log: log.slice(-400) };
  if (code !== 0) throw failureWith(code === -1 ? "cargo could not be started (is it on the PATH?)" : `cargo exited with code ${code}`, data);
  return { data: redactData(data), lines: [`Tests passed for ${repo}. Output kept in logs/agent/${slug}-test.log.`] };
}

// A Markdown report for an issue on the project's own repo: the build, the logs, the crashes.
async function cmdReport(args, flags) {
  const repo = checkRepo(args[0]);
  if (!flags.out) throw usage("report needs --out <file>, a new file outside the launcher folder");
  const outPath = resolve(flags.out);
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  const wsPath = await requireWorkspaceDir(settings, folders);
  const slug = slugOf(repo);
  if (isInside(wsPath, outPath)) throw refused("write the report outside the launcher folder");
  if (await exists(outPath)) throw refused("that file already exists. Choose a new name: nothing is overwritten");
  if (!(await isDir(resolve(outPath, "..")))) throw failure("the folder for --out does not exist");
  const entry = (await knownRepos(settings, wsPath)).find((e) => e.slug === slug) ?? { repo, slug, sources: ["argument"] };
  const project = await projectStatus(wsPath, entry);
  const fence = (lines) => ["```text", ...lines.map((l) => l.replace(/```/g, "'''")), "```"];
  const out = [`# Debug report: ${repo}`, "", `Made by the VILauncher agent tool on ${new Date().toISOString()} (${process.platform}). Names and folders show as <private>.`, ""];
  out.push("## Build", "", `- HEAD: ${project.head ?? "no clone"}`, `- Built from: ${project.built_from ?? "none recorded"}`, `- Installed: ${project.installed ? "yes" : "no"}`, "");
  const { repoDir } = layoutOf(wsPath, slug);
  if (project.clone) {
    const diffStat = (await git(["diff", "--stat", "--no-color"], repoDir)).stdout.trim();
    out.push("## Local changes", "", ...(diffStat ? fence(diffStat.split(/\r?\n/)) : ["None."]), "");
  }
  const jobLog = join(wsPath, "logs", `${slug}.log`);
  out.push("## Last launcher job", "");
  out.push(...((await isFile(jobLog)) ? fence(tailLines(redact(await readFile(jobLog, "utf8")), 300)) : ["No job log yet."]), "");
  const { found } = await gameLogs(wsPath, settings, slug, 200);
  for (const f of found) out.push(`## Game ${f.kind} log: ${f.name}`, "", ...fence(f.lines), "");
  const text = redact(out.join("\n") + "\n", [wsPath]);
  try {
    await writeFile(outPath, text, { encoding: "utf8", flag: "wx" });
  } catch (error) {
    if (error.code === "EEXIST") throw refused("that file already exists. Choose a new name: nothing is overwritten");
    throw failure(`could not write the report: ${error.message}`);
  }
  return {
    data: redactData({ ok: true, written: true, file: outPath, game_logs: found.length }),
    lines: [`Wrote the report to ${outPath}. Read it before attaching it to an issue.`],
  };
}


// Runs the launcher's program with fixed arguments; resolves to { code, stdout, stderr }.
async function runLauncher(args, emit = null, extra = []) {
  const exe = await launcherExe();
  if (!exe) throw failure("the launcher's program was not found. Run this tool from the launcher's agent kit (Settings > Developer).");
  return new Promise((done, reject) => {
    const child = spawn(exe, args, { windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    const onLine = (raw) => {
      const line = redact(raw, extra);
      if (emit) emit(line);
    };
    const splitter = lineSplitter(onLine);
    child.stdout.setEncoding("utf8").on("data", (c) => {
      stdout += c;
      splitter.push(c);
    });
    child.stderr.setEncoding("utf8").on("data", (c) => (stderr += c));
    child.on("error", () => reject(failure("could not start the launcher's program")));
    child.on("close", (code) => {
      splitter.end();
      done({ code: code ?? 3, stdout, stderr });
    });
  });
}

async function cmdDeps(args) {
  const repo = args[0] ? checkRepo(args[0]) : null;
  const { code, stdout, stderr } = await runLauncher(["--runtime-deps", ...(repo ? [repo] : [])]);
  if (code !== 0) throw failure(redact(stderr.trim()) || `the launcher exited with code ${code}`);
  let report;
  try {
    report = JSON.parse(stdout);
  } catch {
    throw failure("the launcher's report was not JSON");
  }
  const lines = [`Runtime on this PC (${report.system}):`];
  for (const d of report.deps ?? []) {
    lines.push(`  ${d.found ? "ok     " : d.required ? "MISSING" : "absent "} ${d.name}${d.detail ? `  (${d.detail})` : ""}`);
  }
  if (report.program) {
    lines.push(`Program: ${report.program} (${report.program_kind})`);
    for (const l of report.libraries ?? []) lines.push(`  ${l.path ? "ok     " : "MISSING"} ${l.name}${l.path && l.path !== l.name ? ` => ${l.path}` : ""}`);
  } else if (repo) {
    lines.push(`No installed program for ${repo}.`);
  }
  for (const note of report.notes ?? []) lines.push(`Note: ${note}`);
  return { data: redactData({ ok: true, ...report }), lines };
}

async function cmdDevRun(args, flags, emit) {
  const repo = checkRepo(args[0]);
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  console.error(WARNING);
  requireChange(settings, flags, "dev-run");
  if (await launcherRunning()) throw refused("VILauncher is running. Close it first, or use Run in console from its window.");
  const ws = workspaceOf(settings, folders);
  const extra = ws ? [ws.path] : [];
  const log = [];
  let stage = null;
  const { code } = await runLauncher(["--dev-run", repo], (line) => {
    if (line.startsWith("STAGE: ")) stage = line.slice("STAGE: ".length);
    log.push(line);
    emit(line);
  }, extra);
  if (ws) await audit(ws.path, `dev-run ${repo}: ${code === 0 ? stage ?? "ended" : `exit ${code}`}`);
  const runs = ws ? await runsOf(ws.path, slugOf(repo)) : [];
  const newest = runs[0] ?? null;
  const data = { ok: code === 0 && !/fail/i.test(stage ?? ""), repo, stage, exit_code: code, run: newest, log: log.slice(-400) };
  if (!data.ok) throw failureWith(code !== 0 ? `the launcher exited with code ${code}` : `the launcher reported: ${stage}`, redactData(data));
  return {
    data: redactData(data),
    lines: [`Developer run finished. Stage: ${stage ?? "not reported"}`, ...(newest ? [`Output: logs/devrun/${newest.log}`, `Script: logs/devrun/${newest.script ?? "none"}`] : [])],
  };
}

// ---------- test harness ----------

const HARNESS_OFF =
  "the test harness is off. Ask the player to turn on Settings > Developer > Test harness in VILauncher. Nothing was run.";
const SCENARIO_NAME = /^[a-z0-9_-]{1,40}$/;

// Runs `VILauncher cli <args> --json`; resolves to { code, data } or throws the launcher's error.
async function launcherCli(args, emit = null) {
  const { code, stdout, stderr } = await runLauncher(["cli", ...args, "--json"]);
  let data = null;
  try {
    data = JSON.parse(stdout);
  } catch {
    // no JSON on stdout: the error is on stderr
  }
  if (code === EXIT.ok || (code === EXIT.verdictFail && data)) return { code, data: redactData(data) };
  let message = `the launcher exited with code ${code}`;
  try {
    message = JSON.parse(stderr.trim().split("\n").pop()).error ?? message;
  } catch {
    if (stderr.trim()) message = stderr.trim();
  }
  if (emit && data?.log) for (const line of data.log) emit(line);
  const error = code === EXIT.refused ? refused(redact(message)) : code === EXIT.usage ? usage(redact(message)) : failureWith(redact(message), redactData(data));
  throw error;
}

async function requireHarness() {
  const settings = await loadSettings(launcherFolders());
  if (!settings.harnessOn) throw refused(HARNESS_OFF);
  return settings;
}

async function cmdHarness(args, flags) {
  const repo = checkRepo(args[0]);
  const settings = await requireHarness();
  console.error(WARNING);
  requireChange(settings, flags, "harness");
  if (flags.scenario && !SCENARIO_NAME.test(flags.scenario)) throw usage("--scenario takes 1 to 40 of a-z, 0-9, - and _");
  if (flags.minutes && !/^[1-9]\d{0,3}$/.test(flags.minutes)) throw usage("--minutes takes a number from 1");
  if (await launcherRunning()) throw refused("VILauncher is running. Close it first, or run the test harness from its window.");
  const ws = workspaceOf(settings, launcherFolders());
  const extra = [...(flags.scenario ? ["--scenario", flags.scenario] : []), ...(flags.minutes ? ["--minutes", flags.minutes] : [])];
  let result;
  try {
    result = await launcherCli(["harness", repo, ...extra]);
  } finally {
    if (ws) await audit(ws.path, `harness ${repo} ${flags.scenario ?? "boot"}: ${result ? result.data?.result ?? `exit ${result.code}` : "error"}`);
  }
  const { code, data } = result;
  const verdict = data?.verdict ?? {};
  const lines = [
    `VERDICT: ${String(data?.result ?? "error").toUpperCase()} (${verdict.scenario ?? flags.scenario ?? "boot"}, ${verdict.duration_s ?? "?"} s)`,
    ...(verdict.reasons ?? []).map((r) => `  ${r}`),
    ...(data?.file ? [`Verdict file: ${data.file}`] : []),
  ];
  return { data, lines, exit: code };
}

async function cmdHarnessList(args) {
  const repo = checkRepo(args[0]);
  await requireHarness();
  const { data } = await launcherCli(["harness-list", repo]);
  const lines = [`Test harness scenarios for ${repo}:`];
  for (const s of data?.scenarios ?? []) lines.push(`  ${s.name.padEnd(16)} ${s.source.padEnd(9)} ${String(s.timeout_s).padStart(6)} s  ${s.description}`);
  for (const problem of data?.problems ?? []) lines.push(`Skipped: ${problem}`);
  return { data, lines };
}

async function cmdHarnessResults(args, flags) {
  const repo = checkRepo(args[0]);
  await requireHarness();
  if (flags.last && !/^[1-9]\d{0,2}$/.test(flags.last)) throw usage("--last takes a number from 1");
  const { data } = await launcherCli(["harness-results", repo, ...(flags.last ? ["--last", flags.last] : [])]);
  const verdicts = data?.verdicts ?? [];
  const lines = verdicts.length
    ? [`Test harness verdicts for ${repo} (newest first):`, ...verdicts.map((v) => `  ${String(v.result).toUpperCase().padEnd(5)} ${String(v.scenario).padEnd(16)} ${String(v.duration_s).padStart(7)} s  ${v.file}${v.reasons?.[0] ? `  ${v.reasons[0]}` : ""}`)]
    : [`No test harness verdicts for ${repo} yet.`];
  return { data, lines };
}

// The developer runs of a project in logs\devrun\, newest first: { stamp, log, script, record }.
async function runsOf(wsPath, slug) {
  const dir = join(wsPath, "logs", "devrun");
  const prefix = slug.replace(/[^A-Za-z0-9_.-]/g, "_") + "-";
  const names = (await filesIn(dir, /^[A-Za-z0-9_.-]+$/)).filter((n) => n.startsWith(prefix));
  const runs = new Map();
  for (const name of names) {
    const m = name.slice(prefix.length).match(/^(\d{8}T\d{6}Z)\.(log|json|sh|command|ps1)$/);
    if (!m) continue;
    const run = runs.get(m[1]) ?? { stamp: m[1] };
    if (m[2] === "log") run.log = name;
    else if (m[2] === "json") run.record = name;
    else run.script = name;
    runs.set(m[1], run);
  }
  return [...runs.values()].sort((a, b) => b.stamp.localeCompare(a.stamp));
}

async function cmdRuns(args) {
  const repo = checkRepo(args[0]);
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  const wsPath = await requireWorkspaceDir(settings, folders);
  const runs = await runsOf(wsPath, slugOf(repo));
  const lines = runs.length
    ? [`Developer runs of ${repo} (newest first), in logs/devrun:`, ...runs.map((r) => `  ${r.stamp}  log ${r.log ?? "-"}  script ${r.script ?? "-"}`)]
    : [`No developer runs of ${repo} yet. Start one with Run in console, or dev-run ${repo} --yes.`];
  return { data: redactData({ ok: true, repo, runs }), lines };
}

async function cmdRunLog(args, flags) {
  const repo = checkRepo(args[0]);
  const tail = tailOf(flags);
  const folders = launcherFolders();
  const settings = await loadSettings(folders);
  const wsPath = await requireWorkspaceDir(settings, folders);
  const runs = await runsOf(wsPath, slugOf(repo));
  let name = runs[0]?.log;
  if (flags.entry) {
    if (!LOG_NAME.test(flags.entry) || !runs.some((r) => r.log === flags.entry)) throw usage(`no run log named ${flags.entry}. Run: runs ${repo}`);
    name = flags.entry;
  }
  if (!name) return { data: { ok: true, repo, found: false }, lines: [`No developer runs of ${repo} yet.`] };
  const text = redact(await readFile(join(wsPath, "logs", "devrun", name), "utf8"), [wsPath]);
  const lines = tailLines(text, tail);
  let command = null;
  const record = runs.find((r) => r.log === name)?.record;
  if (record) {
    try {
      command = JSON.parse(await readFile(join(wsPath, "logs", "devrun", record), "utf8"));
    } catch {
      // the command record is optional
    }
  }
  return {
    data: redactData({ ok: true, repo, found: true, entry: name, command, lines }),
    lines: [`Developer run ${name} (last ${lines.length} lines):`, ...lines],
  };
}

// A failure that also carries the output, so --json callers still get the log.
function failureWith(message, data) {
  const error = failure(message);
  error.data = data;
  return error;
}

function lineSplitter(onLine) {
  let buffer = "";
  return {
    push(chunk) {
      buffer += chunk;
      let at;
      while ((at = buffer.indexOf("\n")) >= 0) {
        onLine(buffer.slice(0, at).replace(/\r$/, ""));
        buffer = buffer.slice(at + 1);
      }
    },
    end() {
      if (buffer) onLine(buffer.replace(/\r$/, ""));
      buffer = "";
    },
  };
}

function launcherRunning() {
  return new Promise((done, reject) => {
    const fail = () =>
      reject(failure("could not check whether VILauncher is running, so Fix was not started"));
    if (WINDOWS) {
      execFile("tasklist", ["/FI", `IMAGENAME eq ${EXE_NAME}`, "/FO", "CSV", "/NH"], { windowsHide: true }, (error, stdout) => {
        if (error) fail();
        else done(/"VILauncher\.exe"/i.test(String(stdout)));
      });
    } else {
      // macOS: `pgrep -f` matches the bundle's program path. Linux: the process name.
      // Exit code 1 means none.
      const args = MACOS ? ["-f", "VILauncher.app/Contents/MacOS/VILauncher"] : ["-x", EXE_NAME];
      execFile("pgrep", args, (error, stdout) => {
        if (error && error.code !== 1) fail();
        else done(String(stdout).trim().length > 0);
      });
    }
  });
}

// Redacts every string value in a result, so escaped paths in JSON are caught too.
function redactData(value) {
  if (typeof value === "string") return redact(value);
  if (Array.isArray(value)) return value.map(redactData);
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, redactData(item)]));
  }
  return value;
}

function helpData() {
  return {
    ok: true,
    commands: [
      { name: "status", args: "", needs: "nothing" },
      { name: "projects", args: "", needs: "nothing" },
      { name: "doctor", args: "", needs: "nothing" },
      { name: "log", args: "<repo> [--entry <name>]", needs: "nothing" },
      { name: "logs", args: "<repo>", needs: "nothing" },
      { name: "game-logs", args: "<repo> [--tail <n>]", needs: "nothing" },
      { name: "patch-status", args: "<repo>", needs: "nothing" },
      { name: "patch-export", args: "<repo> --out <file>", needs: "nothing (writes only the new --out file)" },
      { name: "report", args: "<repo> --out <file>", needs: "nothing (writes only the new --out file)" },
      { name: "fix", args: "<repo> --yes", needs: "agent access on, and --yes" },
      { name: "patch-apply", args: "<repo> <file> --yes", needs: "agent access on, and --yes" },
      { name: "test", args: "<repo> --yes [--clippy]", needs: "agent access on, and --yes" },
      { name: "deps", args: "[<repo>]", needs: "the launcher's program (agent kit or a build)" },
      { name: "dev-run", args: "<repo> --yes", needs: "agent access on, --yes, and the launcher closed" },
      { name: "runs", args: "<repo>", needs: "nothing" },
      { name: "run-log", args: "<repo> [--entry <name>] [--tail <n>]", needs: "nothing" },
      { name: "harness", args: "<repo> --yes [--scenario <name>] [--minutes <n>]", needs: "the test harness and agent access on, --yes, and the launcher closed; exit 0 pass, 4 fail, 3 error" },
      { name: "harness-list", args: "<repo>", needs: "the test harness on" },
      { name: "harness-results", args: "<repo> [--last <n>]", needs: "the test harness on" },
      { name: "cli", args: "<args...>", needs: "the launcher's program; its changing commands need Developer mode, agent access and the launcher closed" },
      { name: "help", args: "", needs: "nothing" },
    ],
    safety: SAFETY,
  };
}

const SAFETY = [
  "Never deletes anything. patch-export never overwrites a file.",
  "Never writes data\\ and never reads saves. game-logs and report read only files named crashes.log there.",
  "Never prints secrets, environment values, or home-folder paths (they show as <private>).",
  "Never runs a shell or a command taken from arguments. Runs only git, cargo test/clippy, --version checks and the launcher's --fix.",
  "fix, patch-apply, test, dev-run and harness are recorded in <workspace>\\logs\\agent-actions.log.",
  "Never commits, pushes, or changes git config.",
  "fix, patch-apply and test need agent access on and --yes. patch-apply refuses patches that leave repos\\<slug>.",
  "Exit codes: 0 ok, 1 refused, 2 usage error, 3 failure, 4 a harness verdict of fail.",
];

function helpLines() {
  const data = helpData();
  return [
    "Usage: node scripts/vilauncher-agent.mjs <command> [arguments] [--json]",
    "",
    ...data.commands.map((c) => `  ${`${c.name} ${c.args}`.trim().padEnd(40)} needs: ${c.needs}`),
    "",
    "Safety rules:",
    ...SAFETY.map((s) => `  - ${s}`),
  ];
}

// args: how many positional arguments the command takes.
const HANDLERS = {
  help: { args: 0, run: async () => ({ data: helpData(), lines: helpLines() }) },
  status: { args: 0, run: cmdStatus },
  projects: { args: 0, run: cmdProjects },
  doctor: { args: 0, run: cmdDoctor },
  log: { args: 1, run: cmdLog, entry: true },
  logs: { args: 1, run: (args) => cmdLogs(args) },
  "game-logs": { args: 1, run: cmdGameLogs, tail: true },
  report: { args: 1, run: cmdReport, out: true },
  test: { args: 1, run: cmdTest, yes: true, clippy: true },
  deps: { args: [0, 1], run: (args) => cmdDeps(args) },
  "dev-run": { args: 1, run: cmdDevRun, yes: true },
  harness: { args: 1, run: cmdHarness, yes: true, scenario: true, minutes: true },
  "harness-list": { args: 1, run: (args) => cmdHarnessList(args) },
  "harness-results": { args: 1, run: cmdHarnessResults, last: true },
  runs: { args: 1, run: (args) => cmdRuns(args) },
  "run-log": { args: 1, run: cmdRunLog, entry: true, tail: true },
  "patch-status": { args: 1, run: (args) => cmdPatchStatus(args) },
  "patch-export": { args: 1, run: cmdPatchExport, out: true },
  fix: { args: 1, run: cmdFix, yes: true },
  "patch-apply": { args: 2, run: cmdPatchApply, yes: true },
};

// ---------- main ----------

function parseArgs(argv) {
  const flags = { json: false, yes: false, out: null, entry: null, tail: null, clippy: false, scenario: null, minutes: null, last: null };
  const positional = [];
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--json") flags.json = true;
    else if (arg === "--yes") flags.yes = true;
    else if (arg === "--clippy") flags.clippy = true;
    else if (["--entry", "--tail", "--scenario", "--minutes", "--last"].includes(arg)) {
      const value = argv[i + 1];
      if (!value || value.startsWith("--")) throw usage(`${arg} needs a value`);
      flags[arg.slice(2)] = value;
      i += 1;
    }
    else if (arg === "--out") {
      const value = argv[i + 1];
      if (!value || value.startsWith("--")) throw usage("--out needs a file path");
      flags.out = value;
      i += 1;
    } else if (arg === "--help" || arg === "-h") positional.unshift("help");
    else if (arg.startsWith("--")) throw usage(`unknown option ${arg}`);
    else positional.push(arg);
  }
  return { command: positional[0] ?? "help", args: positional.slice(1), flags };
}

function printError(error, json) {
  const kind = error instanceof CliError ? error.kind : "failure";
  const message = redact(error.message);
  if (json) {
    const body = { ok: false, error: message, kind };
    if (error.data) body.data = error.data;
    process.stderr.write(JSON.stringify(body, null, 2) + "\n");
  } else {
    process.stderr.write(`${kind === "failure" ? "error" : kind}: ${message}\n`);
  }
  return { usage: EXIT.usage, refused: EXIT.refused }[kind] ?? EXIT.failure;
}

// `cli <args...>`: the launcher's own command line, passed through as it is. Its output is
// redacted line by line; its exit code (0 ok, 1 refused, 2 usage, 3 failure) is this tool's.
async function cmdCli(args) {
  const out = (line) => process.stdout.write(line + "\n");
  let errors = "";
  const exe = await launcherExe();
  if (!exe) return printError(failure("the launcher's program was not found. Run this tool from the launcher's agent kit (Settings > Developer)."), args.includes("--json"));
  return new Promise((done) => {
    const child = spawn(exe, ["cli", ...args], { windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
    const splitter = lineSplitter((raw) => out(redact(raw)));
    child.stdout.setEncoding("utf8").on("data", (c) => splitter.push(c));
    child.stderr.setEncoding("utf8").on("data", (c) => (errors += c));
    child.on("error", () => done(printError(failure("could not start the launcher's program"), args.includes("--json"))));
    child.on("close", (code) => {
      splitter.end();
      if (errors) process.stderr.write(redact(errors.replace(/\s+$/, "")) + "\n");
      done(code ?? EXIT.failure);
    });
  });
}

async function main() {
  if (process.argv[2] === "cli") return cmdCli(process.argv.slice(3));
  let parsed;
  try {
    parsed = parseArgs(process.argv.slice(2));
  } catch (error) {
    return printError(error, process.argv.includes("--json"));
  }
  const { command, args, flags } = parsed;
  const json = flags.json;
  try {
    const handler = HANDLERS[command];
    if (!handler) throw usage(`unknown command "${command}". Run: node scripts/vilauncher-agent.mjs help`);
    const counts = Array.isArray(handler.args) ? handler.args : [handler.args];
    if (!counts.includes(args.length)) throw usage(`${command} takes ${handler.args} argument(s). Run: node scripts/vilauncher-agent.mjs help`);
    if (flags.yes && !handler.yes) throw usage(`${command} does not take --yes`);
    if (flags.out && !handler.out) throw usage(`${command} does not take --out`);
    for (const flag of ["entry", "tail", "clippy", "scenario", "minutes", "last"]) {
      if (flags[flag] && !handler[flag]) throw usage(`${command} does not take --${flag}`);
    }
    // Human lines are printed as they come (fix streams its output); --json prints one object at the end.
    const emit = (line) => {
      if (!json) process.stdout.write(redact(line) + "\n");
    };
    const result = await handler.run(args, flags, emit);
    if (json) {
      process.stdout.write(JSON.stringify(result.data, null, 2) + "\n");
    } else {
      for (const line of result.lines ?? []) process.stdout.write(redact(line) + "\n");
    }
    return result.exit ?? EXIT.ok;
  } catch (error) {
    if (!(error instanceof CliError)) error = failure(error?.message ?? String(error));
    return printError(error, json);
  }
}

process.exitCode = await main();
