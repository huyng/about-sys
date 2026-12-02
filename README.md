## About-sys

About-sys is a minimal cross platform utility to display basic essential system information such as RAM, Disk Space, Hostname, and OS without requiring the user to remember system specific methods of locating that information.


## Installation


```
cargo install --git https://github.com/huyng/about-sys.git 
```


## Usage

Once installed just type command `about` into your terminal


```
about
```

Information displayed:

```
╔══════════════════════════════════════════════════════════════╗
║                    SYSTEM INFORMATION                        ║
╚══════════════════════════════════════════════════════════════╝

🖥️ Hostname:            lotus.local
💿 Operating System:    linux
📌 OS Version:          7.0.0
📦 Distribution:        Ubuntu 26.04 LTS
🔧 Architecture:        amd64
📊 Endianness:          Little Endian
💻 CPU Cores:           10 (Apple M1 Pro)
🖱️ GPU:                 AMD GPU
🧠 Total RAM:           32.0 GB (DDR4-3200)
🗄️ Hard Drives:

    Mount      Used / Total
    ─────────  ─────────────────────────
    /          40.8 GB / 118.4 GB (34%)
    /mnt/data  512.1 GB / 1.76 TB (27%)

🌐 IP Addresses:

    Interface  Address
    ─────────  ─────────────────
    en0        192.168.1.2 (IPv4)

```

### JSON output

Pass `--json` for machine-readable output instead of the aligned block:

```
about --json
```

```json
{
  "os_name": "linux",
  "os_version": "6.8.0-100-generic",
  "distribution": "Debian GNU/Linux 13 (trixie)",
  "arch": "arm64",
  "hostname": "lotus",
  "is_termux": false,
  "is_jailbroken": false,
  "cpu_cores": 10,
  "cpu_name": "Apple M1 Pro",
  "cpu_speed_mhz": 3200,
  "ram_bytes": 34359738368,
  "ram_type": "DDR4-3200",
  "gpu_names": ["AMD GPU"],
  "disks": [
    {
      "mount": "/",
      "total_bytes": 127147253760,
      "used_bytes": 43808669696,
      "used_percent": 34
    }
  ],
  "ip_addresses": [
    {
      "interface": "en0",
      "address": "192.168.1.2",
      "family": "IPv4"
    }
  ]
}
```

Every field is always present. When a platform cannot report a value it is an empty
string, `0` or `[]`, so the shape does not change between runs. Byte counts end in
`_bytes`. An unknown flag prints a usage line to stderr and exits with code 2.
