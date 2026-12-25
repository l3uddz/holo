# Set up a host

This page helps you prepare a new headless server for holo. It covers
Debian 13 (trixie) and Ubuntu. When you finish, the host has Docker, a
btrfs filesystem at `/opt` for app data, the tools that holo uses, and
holo itself. For the words that this page uses, see
[Words holo uses](README.md#words-holo-uses).

Run each step as your own user, not as root. Steps that change the system
use `sudo`.

## Install the base packages

Install the packages that the later steps and holo use:

```sh
sudo apt update
sudo apt install -y ca-certificates curl git unzip zsh htop vnstat btrfs-progs
```

- `htop` shows processes, and `vnstat` counts network traffic. The `vnstat`
  package starts its own service.
- `btrfs-progs` gives the `btrfs` command, which snapshot backups use.

## Turn on security updates

`unattended-upgrades` installs updates every day. It does not
restart the host.

```sh
sudo apt install -y unattended-upgrades
sudo dpkg-reconfigure -plow unattended-upgrades
```

Answer `Yes` when it asks whether to download and install updates
automatically. Ubuntu turns this on by default, so on Ubuntu the package is
usually there already.

On Ubuntu, the default settings install only security updates. On Debian,
they also install the updates of each Debian point release. To install only
security updates on Debian, turn off the line for those updates:

```sh
sudo sed -i -E 's|^(\s*)("origin=Debian,codename=\$\{distro_codename\},label=Debian";)|\1// \2|' /etc/apt/apt.conf.d/50unattended-upgrades
```

Then check which updates it allows:

```sh
sudo unattended-upgrade --dry-run --debug 2>&1 | grep "Allowed origins"
```

You see only origins with `label=Debian-Security`.

Some updates, such as a new kernel, need a restart. Restart the host at a
time that suits you.

## Use zsh

Install [oh-my-zsh](https://ohmyz.sh/), which sets up zsh for you. It
asks whether to make zsh your shell. Answer `Y`.

```sh
sh -c "$(curl -fsSL https://raw.githubusercontent.com/ohmyzsh/ohmyzsh/master/tools/install.sh)"
```

Log out and log in again. The prompt changes to the oh-my-zsh prompt.

## Install Docker

Install Docker Engine and Docker Compose from Docker's own apt repository.
The commands work on Debian and on Ubuntu, because they read the
distribution from `/etc/os-release`:

```sh
. /etc/os-release
sudo install -m 0755 -d /etc/apt/keyrings
sudo curl -fsSL "https://download.docker.com/linux/$ID/gpg" -o /etc/apt/keyrings/docker.asc
sudo chmod a+r /etc/apt/keyrings/docker.asc
sudo tee /etc/apt/sources.list.d/docker.sources > /dev/null <<EOF
Types: deb
URIs: https://download.docker.com/linux/$ID
Suites: ${UBUNTU_CODENAME:-$VERSION_CODENAME}
Components: stable
Signed-By: /etc/apt/keyrings/docker.asc
EOF
sudo apt update
sudo apt install -y docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin
```

See [Install Docker Engine](https://docs.docker.com/engine/install/) for
other systems.

### Configure the Docker daemon

Write `/etc/docker/daemon.json`. It keeps each container log at five files
of 10 MB, and lets Docker publish ports without a proxy process for each
port:

```sh
sudo tee /etc/docker/daemon.json > /dev/null <<'EOF'
{
  "userland-proxy": false,
  "iptables": true,
  "log-driver": "json-file",
  "log-opts": { "max-size": "10m", "max-file": "5" }
}
EOF
sudo systemctl restart docker
```

The log settings apply to containers that Docker creates after the
restart.

### Run Docker as your user

holo runs `docker` as your user. Add your user to the `docker` group:

```sh
sudo usermod -aG docker "$USER"
```

Log out and log in again. Then check that Docker runs without `sudo`:

```sh
docker ps
docker compose version
```

`docker ps` shows a header line, such as `CONTAINER ID   IMAGE   ...`,
with no `permission denied` error. `docker compose version` shows a line
such as `Docker Compose version v2.40.0`. holo needs v2.20.3 or later.

Members of the `docker` group can control the whole host through Docker.
Add only users that you trust.

## Install the tools with mise

[mise](https://mise.jdx.dev/) installs command-line tools for your user.
Install it, and turn it on in zsh:

```sh
curl https://mise.run | sh
echo 'eval "$(~/.local/bin/mise activate zsh)"' >> ~/.zshrc
exec zsh
```

Then install the tools for every folder:

```sh
mise use -g gh btop topgrade restic rclone zoxide fzf
```

If a dotfile tool (such as chezmoi) manages `~/.config/mise/config.toml`, put
host-specific tools in a `.toml` drop-in file under `~/.config/mise/conf.d/`
and run `mise install`.

- `gh` is the GitHub CLI.
- `btop` shows the use of CPU, memory, disks and network.
- `topgrade` updates the system packages and the tools in one run.
- `restic` (0.18.0 or newer, static binary) writes encrypted, incremental
  backups. See [Backup and restore](backup.md).
- `rclone` connects Restic to remote backup storage such as Google Drive or
  Cloudflare R2. See [Backup and restore](backup.md).
- `zoxide` gives you the `z` command, which jumps to a folder that you
  used before from a part of its name, such as `z media`.
- `fzf` finds items in a list as you type. In zsh, `Ctrl+R` searches your
  command history, and `Ctrl+T` finds a file.

`mise ls --global` lists the tools and their versions.

Turn on zoxide and fzf in zsh. Add the lines after the mise line in
`~/.zshrc`, because mise puts both tools on your `PATH`:

```sh
cat >> ~/.zshrc <<'EOF'
eval "$(zoxide init zsh)"
source <(fzf --zsh)
EOF
exec zsh
```

## Make /opt a btrfs filesystem

holo keeps app data in `data_dir`, which is `/opt` by default. Give `/opt`
its own btrfs filesystem. Then holo can back up running apps from a
snapshot, and you can check its space with `holo system btrfs status`.

If `/opt` already holds data, move the data away first, and move it back
after the new filesystem is mounted.

Choose one of the two layouts.

### On a partition or a logical volume

Use this layout when the host has a free partition or LVM logical volume.
This example uses the logical volume `/dev/vg0/opt`. Replace it with your
device. `mkfs.btrfs` erases the device.

```sh
sudo mkfs.btrfs -L opt /dev/vg0/opt
echo 'LABEL=opt /opt btrfs noatime,compress=zstd:1,discard=async,user_subvol_rm_allowed 0 0' | sudo tee -a /etc/fstab
```

### In an image file

Use this layout when the host has one large root filesystem. The image file
is sparse: it takes space on the disk only for the data in it. This example
makes an image of 256 GiB at `/var/lib/opt.btrfs`. Make it no larger than
the free space of the root filesystem.

```sh
sudo truncate -s 256G /var/lib/opt.btrfs
sudo chmod 600 /var/lib/opt.btrfs
sudo mkfs.btrfs -L opt /var/lib/opt.btrfs
echo '/var/lib/opt.btrfs /opt btrfs loop,noatime,compress=zstd:1,discard=async,user_subvol_rm_allowed 0 0' | sudo tee -a /etc/fstab
```

### Mount it

For both layouts, mount the filesystem and give it to your user:

```sh
sudo mkdir -p /opt
sudo systemctl daemon-reload
sudo mount /opt
sudo chown "$(id -u):$(id -g)" /opt
```

`findmnt /opt` shows the filesystem with its options.

The mount options do these things:

- `noatime`: btrfs does not write the time of each read.
- `compress=zstd:1`: btrfs compresses new data with a fast setting.
- `discard=async`: btrfs tells the device, or the image file, about the
  space that it frees. An image file then shrinks again.
- `user_subvol_rm_allowed`: your user can delete the snapshots that holo
  makes. See [Snapshot mode](backup.md#snapshot-mode).

Also check that the weekly trim runs. It returns free space that
`discard=async` missed:

```sh
systemctl is-enabled fstrim.timer
```

It shows `enabled`. If it does not, run
`sudo systemctl enable --now fstrim.timer`.

### Free empty chunks automatically

btrfs stores data in chunks of about 1 GiB. When apps delete data, chunks
can stay allocated while they are mostly empty. The kernel can move the
rest of their data and free them. It does this on its own when you set two
values of the filesystem:

- `bg_reclaim_threshold`: btrfs frees a data chunk once less than this
  percentage of it is used. This needs kernel 5.19 or later.
- `periodic_reclaim`: btrfs also checks the chunks that are already mostly
  empty. This needs kernel 6.11 or later.

`uname -r` shows your kernel.

These values reset at each boot. A `tmpfiles.d` file sets them again after
the filesystems are mounted:

```sh
uuid=$(findmnt -no UUID /opt)
sudo tee /etc/tmpfiles.d/btrfs-reclaim.conf > /dev/null <<EOF
w /sys/fs/btrfs/$uuid/allocation/data/bg_reclaim_threshold - - - - 50
w /sys/fs/btrfs/$uuid/allocation/data/periodic_reclaim - - - - 1
EOF
sudo systemd-tmpfiles --create /etc/tmpfiles.d/btrfs-reclaim.conf
```

On an older kernel, leave out the line of each value that it lacks.
`ls /sys/fs/btrfs/$(findmnt -no UUID /opt)/allocation/data/` lists the
values that your kernel has.

Do not add `nofail` to the `/opt` line in `/etc/fstab`. With `nofail`, the
`tmpfiles.d` file can run before `/opt` is mounted.

To free the chunks that are mostly empty now, run one balance. A balance
moves data between chunks and frees the empty ones. On a large
filesystem it can take a long time, and the apps keep running:

```sh
sudo btrfs balance start -dusage=50 /opt
```

## Tune the host

### Network buffers for TCP and QUIC

Raise the host socket buffer limits, the TCP auto-tuning limits, and the
receive backlog for WAN TCP streams and QUIC (UDP). cloudflared uses QUIC,
and Caddy also uses QUIC if you enable its `http3` option. Silo direct
connections use the same UDP limits:

```sh
sudo tee /etc/sysctl.d/95-network-buffers.conf > /dev/null <<'EOF'
net.core.rmem_max = 16777216
net.core.wmem_max = 16777216
net.core.netdev_max_backlog = 4096
net.ipv4.tcp_rmem = 4096 131072 16777216
net.ipv4.tcp_wmem = 4096 65536 16777216
EOF
sudo sysctl --system
```

- `net.core.rmem_max` and `net.core.wmem_max` (16 MiB): raise the maximum
  socket receive and send buffers for both TCP and UDP. This exceeds the
  7.5 MiB UDP buffer size that cloudflared and Caddy HTTP/3 ask for, stops
  the buffer-size warning that cloudflared logs, and matches the 16 MiB TCP
  auto-tuning cap.
- `net.core.netdev_max_backlog` (4096): raises the per-CPU receive queue
  from 1000 packets to absorb short bursts on the network interface.
- `net.ipv4.tcp_rmem` and `net.ipv4.tcp_wmem`: set the minimum, default, and
  maximum sizes for Linux TCP buffer auto-tuning, with a 64 KiB initial send
  buffer and a 16 MiB cap. Linux grows a connection's buffer only when its
  speed and latency need it.

If you previously created `/etc/sysctl.d/90-quic.conf`, this file overrides
it because `95-` loads after `90-`. You can remove
`/etc/sysctl.d/90-quic.conf`.

### Use BBR congestion control

Congestion control decides how fast a TCP connection sends. Linux uses
cubic by default. Cubic slows down each time a packet is lost or arrives
out of order. On a link that loses packets often, such as a satellite or
mobile connection, one connection can then send less than a video stream
needs, even when both ends have spare bandwidth. A player that gets its
data slower than it plays stops and starts, or plays in slow motion.

BBR is a congestion control that measures the bandwidth and the delay of
the path instead, so random loss does not slow it down as much. Use it
with the `fq` queue, which spaces out the packets that BBR sends. Both
come with the Debian and Ubuntu kernels. Turn them on for every host,
before you create any containers.

BBR applies to TCP. By default, holo's Caddy template keeps HTTP/3 off so
direct routes use HTTP/2 over TCP and benefit from BBR. If you enable `http3`
on Caddy, HTTP/3 clients talk to Caddy over QUIC (UDP), which uses Caddy's
own congestion control instead of TCP BBR.

Load the BBR module now and at each boot, and make BBR and `fq` the
defaults:

```sh
echo tcp_bbr | sudo tee /etc/modules-load.d/bbr.conf > /dev/null
sudo modprobe tcp_bbr
sudo tee /etc/sysctl.d/90-tcp-bbr.conf > /dev/null <<'EOF'
net.core.default_qdisc = fq
net.ipv4.tcp_congestion_control = bbr
EOF
sudo sysctl --system
```

`net.core.default_qdisc` applies only to network interfaces that start
after it is set. A network card that starts before the setting, such as
one that the initramfs starts, keeps its earlier queue. After the next
boot, check the queue with the commands below. Virtual interfaces, such
as the ones that Docker makes for containers, keep `noqueue`. On those,
TCP spaces out BBR's packets itself.

To give the interface of the default route `fq` now, or after a boot that
left it without `fq`, first show its queue:

```sh
iface=$(ip -o route show default | awk '{print $5; exit}')
tc qdisc show dev "$iface"
```

If it shows a queue that you set up yourself, such as `htb`, skip the next
command and keep your setup: replacing the queue removes its classes and
filters. Otherwise, replace it:

```sh
sudo tc qdisc replace dev "$iface" root fq
```

This change lasts until the host restarts.

Check the setting of the host:

```sh
sysctl net.ipv4.tcp_congestion_control
```

It shows `net.ipv4.tcp_congestion_control = bbr`.

Each container has its own network namespace, a separate copy of the
network settings. Docker creates a new namespace each time it starts a
container. Which host settings reach that container depends on the key:

- Host-level settings: `net.core.rmem_max`, `net.core.wmem_max`, and
  `net.core.netdev_max_backlog` apply across the host. Containers use the
  host's socket buffer limits and cannot change them per container.
- Inherited per-namespace settings: `net.ipv4.tcp_congestion_control`,
  `net.ipv4.tcp_rmem`, and `net.ipv4.tcp_wmem` are copied from the host when
  Docker creates the container's network namespace. Containers that Docker
  creates or starts after you apply the host settings inherit them, so
  templates do not set them. A container with `network_mode: host` shares
  the host's namespace and sees host changes at once.
- Non-inherited per-namespace settings: Linux resets
  `net.ipv4.tcp_slow_start_after_idle` (`1`), `net.ipv4.tcp_mtu_probing`
  (`0`), and `net.ipv4.tcp_notsent_lowat` (`4294967295`) to kernel defaults
  in every new container namespace, even if you set them on the host. holo's
  Caddy template sets these three sysctls directly on the Caddy container so
  direct routes keep them across restarts. See
  [Container TCP defaults](caddy.md#container-tcp-defaults). Setting them on
  the host still applies to host processes (such as `rclone` or SSH) and
  `network_mode: host` containers, and does not conflict with Caddy.

Caddy accepts direct-route connections inside its own container, so Caddy's
namespace decides how fast it sends to clients. On a host that already ran
containers before you turned on BBR or raised `tcp_rmem` and `tcp_wmem`,
those containers keep their earlier values until they start again. Restart
them, or restart the host. For example, restart Caddy:

```sh
docker restart caddy
```

Then check the setting in Caddy's namespace. The Caddy image holds only
the `caddy` program, so read it from the host:

```sh
sudo nsenter -t "$(docker inspect -f '{{.State.Pid}}' caddy)" -n cat /proc/sys/net/ipv4/tcp_congestion_control
```

It shows `bbr`. A restart closes the open connections of that container,
so clients reconnect.

### Keep your services running after you log out

holo runs scheduled backups as a systemd user timer. Lingering keeps your
user's timers running when you are logged out:

```sh
sudo loginctl enable-linger "$USER"
```

holo also tries this when you turn on scheduled backups.

### Set the timezone

The backup timer runs in the `timezone` preference when you set it, and in
the host's timezone otherwise. Check the time and the timezone:

```sh
timedatectl
```

`System clock synchronized: yes` shows that the clock is correct. To change
the timezone, run a command such as:

```sh
sudo timedatectl set-timezone Europe/London
```

## Install holo

Install holo as [Getting started](getting-started.md#install-holo)
describes. It installs holo into `~/.local/bin`. zsh does not read
`~/.bashrc`, so add that folder to your `PATH` in `~/.zshrc`:

```sh
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc
exec zsh
holo --version
```

holo uses `/opt` as `data_dir` by default, so you do not need to set it.

## Check the host

Run read-only diagnostic checks across Docker, Compose, configuration,
`env.toml` permissions, `data_dir`, btrfs, `btrfs_nocow`, registered stacks,
`restic`, `rclone`, and credential presence:

```sh
holo system doctor
```

holo prints one line per check (`ok`, `warn`, `fail`, or `skip`) and exits
with `0` when no check fails (`1` when one or more checks fail). Each command
check times out after 10 seconds and fails if the tool hangs. If
`config.toml` or `env.toml` is invalid, holo prints the load error on stderr
and exits with `1` before the checks run, so no check rows are printed. It
prints only known credential variable names (including `GITHUB_TOKEN`,
`GH_TOKEN`, and `RESTIC_PASSWORD`), never values, and changes nothing on the
host.

Check the btrfs filesystem of `data_dir`:

```sh
holo system btrfs status
```

On a host with the image file layout, you see lines such as:

```text
filesystem  00000000-0000-4000-8000-000000000001
mounted at  /opt
data_dir    /opt, the top of the filesystem
device      /dev/loop0
image file  /var/lib/opt.btrfs: 2.1 GiB on disk, 256.0 GiB in size
size        256.0 GiB, 251.5 GiB unallocated
data        1.9 GiB used of 2.5 GiB allocated
metadata    5.3 MiB used of 1.0 GiB allocated
reclaim     on at 50%, periodic
verdict     no balance needed
```

- `data_dir` says whether `/opt` is the top of the filesystem. If it says
  `inside the filesystem`, reclaim and balance act on the whole
  filesystem, not only on `data_dir`.
- `image file` shows how much of the root filesystem the image takes.
- `size` shows the space that no chunk uses yet.
- `data` and `metadata` show how much of their chunks is in use. On a
  filesystem with mixed block groups, one `mixed` row replaces both.
- `reclaim` shows the setting from
  [Free empty chunks automatically](#free-empty-chunks-automatically).
- `operation` appears while a balance runs.
- `verdict` says whether a balance would help. Unused space inside chunks
  costs no disk space once it is trimmed, so holo suggests a balance only
  when unallocated space is below 10% of the size and data chunks hold at
  least 1 GiB of unused space. Without such space, btrfs cannot make new
  chunks, and writes can fail with `No space left on device` while `df`
  still shows free space.

The command only reads. It needs no `sudo`.

### Convert existing database folders to `nodatacow`

If a service declares `holo.btrfs.nocow` and already has copy-on-write files
inside that folder on btrfs, preview and convert them with:

```sh
holo system btrfs nocow media/plex --dry-run
holo system btrfs nocow media/plex
```

`holo system doctor` also reports non-`+C` files, unreadable folders, and
leftover migration folders in its `btrfs_nocow` row. For the label format and
btrfs trade-offs, see
[Disable btrfs copy-on-write for database folders](services.md#disable-btrfs-copy-on-write-for-database-folders).

Then create your first stack, as [Getting started](getting-started.md#make-a-stack)
describes, and see whether a backup can use a snapshot:

```sh
holo backup create --dry-run
```

## Keep the host up to date

- `topgrade` updates the system packages, the mise tools and oh-my-zsh.
- `holo update` updates holo, its plugins and its template files. See
  [Updating holo](updating.md).

## Firewall

Docker writes its own firewall rules. A port that a container publishes,
such as `ports: ["8080:80"]`, is open to the internet even when `ufw`
blocks it. holo's routes do not publish ports: Dockflare reaches services
through the tunnel. Of the templates, Caddy publishes 80 and 443, and
Dockflare publishes its UI on `127.0.0.1` only. Publish other ports only
when you mean to expose them.

## If something goes wrong

- `docker: permission denied`: your session does not have the `docker`
  group yet. Log out and log in again.
- `mount: /opt: wrong fs type`: the device or image file has no btrfs
  filesystem, or `btrfs-progs` is missing. Check the device in
  `/etc/fstab`.
- `holo system btrfs status` says `data_dir /opt is not on a btrfs
  filesystem`: `/opt` is not mounted. Run `sudo mount /opt` and check
  `findmnt /opt`.
- `reclaim off` after a restart: the `tmpfiles.d` file names another
  filesystem. A new `mkfs.btrfs` gives the filesystem a new UUID. Write
  the file again with the current UUID.
- `reclaim not supported by this kernel`: the kernel has no automatic
  reclaim. Run a balance after you delete a lot of data.
- `sysctl: setting key "net.ipv4.tcp_congestion_control": No such file or
  directory`: the kernel has no BBR module.
  `sysctl net.ipv4.tcp_available_congestion_control` lists the choices
  that the kernel has.
- A container still shows `cubic`: it started before the change. Restart
  it, as
  [Use BBR congestion control](#use-bbr-congestion-control)
  describes.
- The image file stays large after you delete data: wait for the weekly
  trim, or run `sudo fstrim -v /opt`.
- `verdict` says that unallocated space is low: run the balance from
  [Free empty chunks automatically](#free-empty-chunks-automatically).
  If it says that the filesystem is nearly full, delete data or make the
  filesystem larger.
