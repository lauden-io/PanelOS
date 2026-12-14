# Preparing the computer

PanelOS is built and installed from a computer: Windows 10/11, Linux, or a Mac. You prepare it once; it then serves every panel you install, of every model. The install guide of your panel ([install.md](install.md)) says when to come here and where to go on afterwards.

## How to type the commands

Everything happens in one **terminal window** on the computer: the **Ubuntu** window on Windows ([Windows](#windows) below installs it), a terminal on Linux, or on a Mac the Terminal window connected to the Linux virtual machine ([Mac](#mac)).

- Copy a command from this page and paste it into the window: **right-click** in the Ubuntu window, **Ctrl+Shift+V** in a Linux terminal, **Cmd+V** in the Mac Terminal. Then press **Enter**.
- Wait until the command has finished: the window shows the prompt again, a line ending in `#`, for example `root@PC:~#`. Only then paste the next one.
- Paste the commands **one at a time**, in the order of the guide. Each grey box is one command.
- Replace anything in `<angle brackets>` with your own value and leave out the brackets.
- Some lines only store a value for the later commands, for example `PANEL=192.168.1.50`. They print nothing. The value is kept while the window stays open; if you close the window, open it again, type `sudo -i`, and repeat these lines (they are marked **"Set again after reopening"**).

## 1. Prepare the computer

PanelOS is built on Linux.

### Windows

Windows runs Linux in WSL, a Linux system inside Windows.

1. Click Start, type `PowerShell`, right-click **Windows PowerShell** and choose **Run as administrator**.
2. Paste this and press Enter:

   ```
   wsl --install -d Ubuntu-24.04
   ```

3. Restart the computer when it asks you to.
4. Open **Ubuntu 24.04** from the Start menu. The first time it asks for a user name and a password: choose any (you need the password in a moment). This window is the **Ubuntu window** of this guide.

### Linux

Use Ubuntu 24.04 or a similar distribution and open a terminal.

### Mac

On a Mac the build runs in a Linux virtual machine with the free UTM app. The build needs an x86-64 (Intel) Linux system:

- on an **Intel Mac** UTM runs it at full speed;
- on a **Mac with Apple silicon** (M1 and later) UTM has to emulate an Intel processor, which works but is slow: the first build can take many hours.

This route has not been tested yet; the UTM screens may look slightly different.

1. Download and install UTM from [mac.getutm.app](https://mac.getutm.app/).
2. Download the **Ubuntu Server 24.04 LTS** installer for **amd64 (x86-64)** from [ubuntu.com/download/server](https://ubuntu.com/download/server) (a file like `ubuntu-24.04.x-live-server-amd64.iso`).
3. In UTM select **+** → **Create a New Virtual Machine**:
   - Intel Mac: **Virtualize**; Apple silicon: **Emulate**.
   - Operating system: **Linux**.
   - Boot ISO image: **Browse** and select the downloaded file. On Apple silicon set the architecture to **x86_64**.
   - Memory: at least **8192 MB**; CPU cores: as many as offered (at least 4).
   - Storage: at least **80 GB**.
   - Save, then start the virtual machine with the **play** button.
4. Install Ubuntu with the default answers. Choose a user name and password, and tick **Install OpenSSH server** when it is offered. When the installation asks to restart, remove the installer first (in UTM: the CD/DVD icon → **Clear**), then restart.
5. Log in in the virtual machine window and find its address with this command (it prints the address, for example `192.168.64.5`; if it prints more than one, use the first):

   ```
   hostname -I
   ```

6. On the Mac, open **Terminal** (Applications → Utilities) and connect to the virtual machine (replace the user and the address):

   ```
   ssh <user>@<address of the virtual machine>
   ```

   Answer `yes` to the question about the fingerprint and type the password. From now on this Terminal window is the window of this guide: paste with **Cmd+V**, and continue with "Install the tools" below.

### Install the tools

In the Ubuntu window (or Linux terminal), become the administrator (root). It asks for the password you chose:

```
sudo -i
```

The prompt now ends in `#`. Install the tools the build needs:

```
apt update && apt install -y build-essential bc bison flex cpio rsync unzip wget curl git file patch python3 libssl-dev libelf-dev libncurses-dev device-tree-compiler gcc-aarch64-linux-gnu lz4 zstd openssh-client adb
```

## 2. Download PanelOS and its sources

```
git clone https://github.com/lauden-io/PanelOS.git /root/PanelOS
```

```
cd /root/PanelOS && tools/fetch_sources.sh
```

The second command downloads the Linux kernel and Buildroot (a few GB). It ends with a line like `kernel: 7.3.1  buildroot: 2026.08.1`.
