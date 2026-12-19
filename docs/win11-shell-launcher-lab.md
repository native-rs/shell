# Windows 11 Shell Launcher: disposable VM acceptance

**Status:** plan only. The public Shell installer does not set a logon shell. The Workspace Lab is opt-in and not packaged. Do not follow any policy-changing steps on a workstation, on GitHub Actions' Windows Server, or on a machine that has not been explicitly approved as a disposable VM.

## What already passed

[Windows Server 2025 evidence](https://github.com/native-rs/shell/actions/runs/50468141516/artifacts/17302265936), at the lab's bf07c8201ed4584b823b5a1adf1cf3abcd5a8c79: two real interactive Workspace sessions, owned desktop/panel and physical click into Start. Independent guard stop ended the exact owned child (exit 74) in 35 ms and 27 ms with all owned windows gone. The existing Explorer, its taskbar/working area and Winlogon settings did not change. This proves controlled side-by-side reset only. It is not a Windows 11 login test.

## What the free Windows 11 CI image can and cannot prove

[Read-only windows-11-arm run](https://github.com/native-rs/shell/actions/runs/50477907547) ([JSON receipt](https://github.com/native-rs/shell/actions/runs/50477907547/artifacts/17306022084)) reported Windows 11 Enterprise ARM64, build 26200.10251, client role and ARM64 PowerShell. The runner was in active console session 2 on WinSta0 and its Default input desktop opened. Explorer owned the actual shell desktop and taskbar, both unchanged. The optional Client-EmbeddedShellLauncher feature was present but disabled; the WESL class was not visible in that untouched baseline.

The disposable probe was visible and received thread-local focus, but did not become the real system foreground window. Therefore no test key was sent and real foreground input was not proven. The run did not enable Shell Launcher, enroll the device, change its registry or attempt sign-out/logon. It provides Windows 11 ARM64 desktop/feature inventory only, not a substitute for the private interactive x64 VM or exact product acceptance. Standard runner availability: [GitHub-hosted runners reference](https://docs.github.com/en/actions/reference/runners/github-hosted-runners).

## 1. Check the VM before approving any mutation

- Private, unjoined Windows 11 Enterprise x64 guest (or a verified compatible Enterprise edition), using the hypervisor console, not an RDP/browser/CI-only desktop. No organizational policy, MDM, personal profile, secrets or production data. Record OS edition/build, DPI, console method, device architecture and virtual disk identity; no credentials in evidence. The [Shell Launcher edition list](https://learn.microsoft.com/windows/configuration/shell-launcher/) excludes Home and Pro.
- Create a baseline checkpoint with standard Windows Explorer and record the precise checkpoint ID. Demonstrate console access and restore the checkpoint **before** enabling anything. Keep the clean checkpoint unmodified and return to it if neither account can sign in.
- Create distinct local accounts in the guest: one non-admin disposable test user; one recovery administrator with no custom shell assignment. Confirm both can sign in using the console and start stock Explorer. Avoid automatic logon and overlapping group targeting. Record only the test SID and role within the private test report.
- Run the read-only preflight below from the guest. The caller must attest the host-side checkpoint and get explicit approval for that VM; this check does not enable any Windows feature, bind accounts, start Shell, or install software.

~~~powershell
.\scripts\qa\check-win11-shell-launcher-vm.ps1 -SnapshotId 'clean-shell-vm-id'
~~~

If a device or role is uncertain, or the preflight or checkpoint rehearsal fails, stop. A positive preflight is not approval.

## 2. Establish independent recovery before enabling the test user

On the specifically approved guest only, use Microsoft's [Shell Launcher V2 Assigned Access configuration](https://learn.microsoft.com/windows/configuration/shell-launcher/configuration-file) and its [documented management and removal path](https://learn.microsoft.com/windows/configuration/shell-launcher/configure). Use one control plane for applying and removing the test policy; do not combine CSP and hand-edited registry settings.

- A future reviewed test configuration should set the **default profile to Explorer** and assign only the test account to an explicitly identified, admin-owned desktop supervisor. Do not bind a group, set autologon or assign the recovery account. No device restart or shutdown as a crash action. Check the configuration with the recovery administrator and test unassignment/stock restoration with a harmless fixture first.
- The admin must be able to sign into their stock Explorer session, remove the test profile with the **same official management method**, and disable/remove the test feature policy without any button in Shell. The VM console and host checkpoint are the second recovery path, outside the guest. For the WMI route, review the [per-SID removal](https://learn.microsoft.com/windows/configuration/shell-launcher/wesl-usersettingremovecustomshell) and [disable API](https://learn.microsoft.com/windows/configuration/shell-launcher/wesl-usersettingsetenabled); apply no direct Winlogon registry edits on any guest.
- Only a purpose-built login supervisor may be the assigned shell, and it must remain alive as long as it supervises the session. A bare current Shell.exe, temporary launcher, installer, PowerShell script or guard that exits after spawning Explorer is not eligible. Pin and hash the compiled supervisor, Shell, configuration and distinct signed Explorer fallback. The disposable account cannot modify the binaries or supervisor policy. Confirm any proposed fallback stays in that session and never restarts the whole machine.

There is intentionally **no enabled/apply configuration** included here. The exact login supervisor and rollback control still need review and independent failure tests before the first Shell login.

## 3. Prove normal behavior on the same VM and accounts

| Check | Evidence required |
| --- | --- |
| Boot, sign-in, lock, sign-out, reboot | Test user repeatedly gets the Native workspace at genuine sign-in; stock recovery administrator gets Explorer before and after the test. No blank desktop, re-launch storm or logoff interference. |
| Desktop, Start and search | Desktop, keyboard navigation, shortcuts, pinning and search work; launch a desktop executable and a packaged app. Record first useful paint, idle CPU and private bytes against stock on this same guest. |
| Taskbar and session behavior | Open, switch, close and group windows; secondary monitor, display scaling and accessibility; show only capabilities actually implemented, and retain necessary system affordances. |
| Tray and quick settings | Notification icons, clock, sound/network status and controls, flyouts and accessibility must work or have explicit supported Windows entry points. Absent does not count as replaced. |
| Native components vs stock | From real UI, check installed/enabled, disabled, missing and stale provider independently, including Path, Run and Hub. Keep the default stock action when appropriate; do not double-execute an ambiguously delivered action. |
| Damaged or missing shell | Test rapid exit, hang, missing executable, invalid configuration and deliberate stop separately, with bounded outcomes and no unrelated process termination. The independently controlled stock recovery path must still work. |
| Opt-out with Shell unavailable | Recover without opening Shell or using any UI in the product. From recovery admin remove only the test assignment and policy as approved; sign out and verify test account stock Explorer on re-login and after reboot. Verify both profiles end in baseline; prove again by restoring the host checkpoint. |

Do not label the project a full replacement until every required role passes and the same exact build passes genuine Windows 11 logon, opt-out and recovery. Server hosted workflow, synthetic messages, screenshots of mockups and side-by-side windows are not substitutes.
