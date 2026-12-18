// Socket Firewall Free can report a risk without returning a failure status.
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { stripVTControlCharacters } from 'node:util';

const args = process.argv.slice(2);
// npm outdated exits 1 for available updates. Accept only a valid update report.
const outdated = args.join(' ') === '--allow-outdated npm outdated';
let report = '';
if (outdated) {
  args.shift();
  args.push('--json');
}
const child = spawn('sfw', args, { detached: true, stdio: ['ignore', 'pipe', 'pipe'] });
if (outdated) child.stdout.on('data', (chunk) => { report += chunk; });
let blocked = false;
for (const [input, output] of [[child.stdout, process.stdout], [child.stderr, process.stderr]]) {
  input.pipe(output);
  createInterface({ input }).on('line', (raw) => {
    const line = stripVTControlCharacters(raw);
    // Build tools also print warnings. Identify Socket messages and risk findings.
    const socket = /\bsfw\b|\bsocket(?:dev)?\b/i.test(line);
    const warning = /\b(?:warn(?:ing)?|alerts?|blocked|denied)\b|\u26A0/i.test(line);
    const risk = /\b(?:malware|malicious)\b/i.test(line);
    if (blocked || !(risk || (socket && warning))) return;
    blocked = true;
    console.error('Socket Firewall warning. Review the package and version before continuing.');
    try {
      process.kill(-child.pid, 'SIGKILL');
    } catch (error) {
      if (error.code !== 'ESRCH') throw error;
    }
  });
}
child.on('error', (error) => { console.error(error.message); process.exitCode = 1; });
child.on('close', (code) => {
  if (outdated && !blocked && code === 1) {
    try {
      const entries = Object.values(JSON.parse(report));
      if (entries.length && entries.every((entry) => entry.wanted && entry.latest)) return;
    } catch {
      // Invalid output is an error.
    }
  }
  process.exitCode = blocked ? 1 : (code ?? 1);
});
