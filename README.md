# <img src="packaging/icon.png" width="48" height="48" align="absmiddle" alt="UsbTether icon"> UsbTether

USB tethering for Android phones on macOS. Plug in the phone, turn on USB tethering, and the Mac uses the phone's mobile data. A phone is only used after you approve it once.

macOS has no driver for RNDIS, the protocol Android phones (Samsung in particular) use for USB tethering. UsbTether is a userspace one: a small background service (`usbtetherd`) speaks RNDIS to the phone and moves its traffic over a `utun` network interface. No kernel extension is needed. `UsbTether.app` asks before a new phone is used and lists the approved phones.

## Requirements

- macOS 13 (Ventura) or later, on Apple silicon or Intel.
- An Android phone whose USB tethering uses RNDIS. Samsung Galaxy phones are the tested case. Some newer phones use NCM instead of RNDIS for USB tethering; this service does not handle those.

## Install

```sh
brew tap PhilRoli/tap
brew install --cask usbtether
```

The install asks for your administrator password once, to install the background service (`usbtetherd`, a root launch daemon).

The app must be at `/Applications/UsbTether.app`: the service launches it from there, so after an `--appdir` install the approval popup never appears (the service only logs the waiting phone).

## First phone

Plug the phone in and turn on USB tethering. A popup asks whether to approve it:

- **Approve**: the phone is added to the allowlist and tethering starts. From then on it connects whenever it is plugged in with tethering on.
- **Not now** (or closing the window while the prompt is shown): the phone is not asked about again until it is unplugged and plugged back in. Logging out, restarting or shutting down does not count as "Not now".

Phones that do not report a serial number are approved by their USB vendor and product ID alone; the popup says so.

## How it behaves

- While tethering, all of the Mac's internet traffic goes through the phone, ahead of Wi-Fi or Ethernet. Traffic to your local network (printers, NAS) still uses Wi-Fi or Ethernet.
- Unplugging the phone or turning tethering off restores normal networking at once; Wi-Fi's route was never removed.
- One phone tethers at a time.

## Removing phones

Open UsbTether.app and remove the phone from the list. A phone that is tethering right now is disconnected.

## Troubleshooting

The service logs to `/var/log/usbtether.log` (readable by administrators):

```sh
tail -f /var/log/usbtether.log
```

- **No popup appears**: check that the app is at `/Applications/UsbTether.app` and that USB tethering is turned on on the phone (the log says "waiting for approval" once the phone is seen).
- **"phone did not answer DHCP"**: the phone's mobile data is probably off, or tethering is still starting; it retries on its own.
- **"refusing it" after a lease line**: the address the phone handed out clashes with an address or gateway this Mac already uses. Turn USB tethering off and on so the phone picks new addresses.
- **"link keeps dropping"**: the phone keeps resetting the connection; the service waits longer between attempts (up to a minute) so it does not destabilise the phone. Try another cable or port.

### Advanced options

`usbtetherd` normally runs as a launch daemon. For debugging it can run in the foreground after stopping the service:

```sh
sudo launchctl bootout system/com.philipp.usbtether
sudo /Library/PrivilegedHelperTools/usbtetherd --test
sudo launchctl bootstrap system /Library/LaunchDaemons/com.philipp.usbtether.plist   # restart the service afterwards
```

- `--test` brings the link up but only routes sockets bound to the interface over it (e.g. `curl --interface utun5`), leaving the Mac's normal connection alone.
- `--multipacket` lets the phone batch several frames per USB transfer. It is off by default because it has crashed Samsung phones' kernels.

## Uninstall

```sh
brew uninstall --cask usbtether
```

This stops and removes the service. `brew uninstall --zap --cask usbtether` also removes the approved phones and the logs.

## Security model

The allowlist decides which phones are used; it is not authentication.

- A phone is identified by its USB vendor ID, product ID and serial number, all reported by the device itself. A device that clones an approved phone's USB identity is accepted.
- Phones without a serial number share one ID per model: approving one approves every device with the same vendor and product ID.
- Any process running as a member of the `admin` group (or as root) can approve a pending phone over the local control socket (`/var/run/usbtether.sock`) without anyone clicking Approve.
- An approved phone carries all of the Mac's internet traffic while tethering, like any router. The service refuses addresses from the phone that clash with the Mac's own addresses or gateways.
- During `brew install` the installer runs a script from the app bundle as root. The bundle sits in a user-writable location, so a process running as the same user could race to modify it in that short window. The installer refuses symlinked or group/world-writable files and verifies the copy it installs, but closing this fully would need Developer ID signing or a root-owned installer package.
- Builds are ad-hoc signed and not notarized. The installer removes the quarantine flag from the installed service and from the app, so Gatekeeper does not block them after a checksum-verified `brew install`.

## Credits

UsbTether started as a trimmed fork of [rtether](https://github.com/nkazbekov/rtether) by Nurzhan Kazbekov, whose userspace RNDIS, DHCP and packet code is still its core. It also builds on ideas from [erg-tether](https://github.com/ergdevops/erg-tether). The approval allowlist, control socket, approval app and installer are new.

## License

MIT OR Apache-2.0, at your option; see `LICENSE-MIT` and `LICENSE-APACHE`. Maintainers: see [RELEASING.md](RELEASING.md).
