#!/usr/bin/env bash
# 编译并打包简阅的 Arch 包，可选地用 pacman -U 安装。
#
# 用法：
#   scripts/package-arch.sh            # 只编译、打包
#   scripts/package-arch.sh --install  # 打包后 sudo pacman -U，并清理遮蔽 /usr/bin 的旧手工安装
#
# 依赖：cargo、makepkg、fakeroot（base-devel）。本机 Cargo 由 rustup/mise 提供，
# 所以 makepkg 用 --nodeps 跳过 rust 包的安装检查；运行时依赖仍写入包元数据。
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"

install_after=false
for arg in "$@"; do
  case "$arg" in
    --install) install_after=true ;;
    -h|--help)
      sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "未知参数：$arg" >&2
      exit 2
      ;;
  esac
done

version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n1)
[[ -n "$version" ]] || { echo "无法从 Cargo.toml 读取版本号" >&2; exit 1; }

pkgbuild=packaging/arch/PKGBUILD
current=$(sed -n 's/^pkgver=//p' "$pkgbuild" | head -n1)
if [[ "$current" != "$version" ]]; then
  sed -i "s/^pkgver=.*/pkgver=$version/" "$pkgbuild"
  echo "PKGBUILD 版本号已同步：$current -> $version"
fi

echo "==> 编译并打包 jian-yue $version"
(
  cd packaging/arch
  makepkg --force --noconfirm --nodeps --cleanbuild
)

package=$(find packaging/arch -maxdepth 1 -name "jian-yue-$version-*.pkg.tar.zst" \
  -printf '%T@ %p\n' | sort -nr | head -n1 | cut -d' ' -f2-)
[[ -n "$package" ]] || { echo "未找到生成的 pacman 包" >&2; exit 1; }
echo "==> 包：$package"

if [[ "$install_after" == true ]]; then
  echo "==> pacman -U $package"
  if sudo -n true 2>/dev/null; then
    sudo pacman -U --noconfirm "$package"
  elif command -v run0 >/dev/null 2>&1; then
    # Omarchy/无缓存 sudo 凭据时走 polkit。
    run0 pacman -U --noconfirm "$package"
  else
    sudo pacman -U --noconfirm "$package"
  fi

  # 旧的手工安装会遮蔽 /usr/bin/jian-yue，且用户级 desktop 文件仍指向旧路径。
  if [[ -L "$HOME/.local/bin/jian-yue" ]]; then
    rm -f "$HOME/.local/bin/jian-yue"
    echo "已移除遮蔽包内程序的 $HOME/.local/bin/jian-yue"
  fi
  desktop="$HOME/.local/share/applications/jian-yue.desktop"
  if [[ -f "$desktop" ]] && grep -q "$HOME/.local/opt/jian-yue" "$desktop"; then
    mv "$desktop" "$desktop.pre-pkg.bak"
    echo "旧用户级 desktop 文件已备份为 $desktop.pre-pkg.bak"
    update-desktop-database -q "$HOME/.local/share/applications" >/dev/null 2>&1 || true
  fi
  echo "已安装：$(pacman -Q jian-yue)"
fi
