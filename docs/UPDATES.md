# 应用内自动更新

状态：macOS 已实现（ADR-0016，2026-12-18）。Windows / Linux 不在此范围内。

## 用户看到的流程

设置 →「软件更新」显示当前版本，并默认在每次启动时检查 GitHub 上的 Olyvo 发布清单；可关闭「启动时自动检查更新」。也可以随时手动检查。

1. **检查**：读取固定地址的签名清单，比较版本。没有新版本时不下载任何东西。
2. **下载**：用户点「下载更新」后，把当前架构的 zip 流式写到应用数据目录的私有暂存目录；界面显示真实字节进度，可取消。
3. **校验**：先比对签名清单中的大小，再计算 SHA-256；验证通过后用 ditto 解压，并核对 Olyvo.app 的 bundle id、版本号和可执行文件。
4. **安装**：用户点「安装并重启」。现有进程启动同二进制的 helper 模式后退出；helper 等旧进程退出，将旧 Olyvo.app 改名为同目录备份，再把已校验的新 .app 换入原名并启动。
5. **确认**：新版本第一次窗口成功打开后写一个 confirmation 标记；helper 收到后删除备份。若新版本 30 秒内没有确认（或提前退出），helper 杀掉它、把新包移走、恢复备份并重新启动旧版本。界面会显示上次结果（已更新 / 已恢复原版本 / 安装未完成）。

从 cargo run 或裸二进制启动时，检查仍可用，但「安装并重启」被禁用，不会替换正在运行的开发构建。手动 DMG 安装仍保持可用。

## 信任模型

- **更新源**：生产环境固定为 https://github.com/Lhy723/olyvo/releases/latest/download/olyvo-update.json 。这是 GitHub Release 的 latest 非预发布 release 资产；HTTP 跳转最多 5 次。传输入口可用环境变量 OLYVO_UPDATE_FEED_URL 覆盖为 https 或本机回环地址，供测试使用；它不能绕过签名校验。
- **签名信封**：schema 1 JSON，字段 schema=1、payload=base64(UTF-8 manifest JSON)、signature=base64(RSA PKCS#1 v1.5 over SHA-256)。签名覆盖解码后的 payload 原始字节，不覆盖 JSON 空白或字段编码。
- **信任根**：仓库中的 [assets/update-signing-public.pem](../assets/update-signing-public.pem)（RSA-3072）被编译进 olyvo-update。私钥不入库，只应在发布环境以 0600 保存。验证使用 macOS 自带 /usr/bin/openssl dgst -sha256 -verify；这样无需新增直接密码学依赖，验签与网络、解析逻辑隔离。
- **清单**：{schema, version, notes, targets:[{target,url,sha256,size}]}。版本仅接受无后缀的 主.次.补丁；目标须匹配 macos-aarch64 或 macos-x86_64。url 必须 https（仅回环 http 用于本机测试），且不能含用户名/密码。size 在 1..1.5 GB；SHA-256 为 64 位小写十六进制。版本不高于当前版本 → 已是最新，不接受降级。未知字段会被拒绝。
- **完整性**：下载文件必须精确匹配签名清单的大小和 SHA-256；解压前用 unzip -Z1 校验 zip 条目只位于 Olyvo.app/ 且无 ..、绝对路径或重复路径；解压后（ditto）核对 CFBundleIdentifier=app.olyvo.desktop、CFBundleShortVersionString 与签名版本一致、CFBundleExecutable 存在。只有全部通过才会出现「安装并重启」。
- **安装替换**：helper 只接受更新状态目录里的 apply-*.json，暂存路径必须在 updates/ 内，旧包必须能看到相同 bundle id 与可执行文件。备份、暂存、确认标记都在应用数据目录或旧 .app 的同父目录；失败路径不会静默覆盖。
- **不做的事**：不自动安装（必须点安装并重启）；不继承系统代理（ureq 配置 proxy=None）；不发送账号、文件名、路径或使用数据；不保存遥测。检查请求带固定 User-Agent: Olyvo/<version>，只访问更新源和清单指定的更新包地址。
- **范围限制**：仅全量 zip，无差分包；只跟随 GitHub latest 清单；不验证 macOS codesign/notarization（发布流程仍应签名、公证）；确认成功后不保留旧版本供手动回滚（只有启动确认失败才自动恢复）。升级时应用需要能从当前 .app 的父目录改名/写入；无权限时在替换前失败并保留旧版本。
- **密钥丢失/轮换**：丢掉私钥后旧版本无法验证新 feed，因此无法走应用内更新；只能手动安装带新公钥的新版本。轮换公钥的版本必须由旧私钥签名的 feed 推下去（并随新 app 内嵌新公钥），或做一次性人工安装。

## 发布一个自动更新

1. 更新版本号（Cargo.toml 的 workspace version）、CHANGELOG，提交并打 vX.Y.Z tag。
2. 为每个架构构建签名/公证后的 app，并同时生成给首次安装者的 DMG 与应用内更新用 zip：

       OLYVO_ARCH=arm64 OLYVO_BUILD_DMG=1 OLYVO_BUILD_UPDATE_ZIP=1 OLYVO_CODESIGN_IDENTITY="Developer ID Application: …" OLYVO_NOTARY_PROFILE="…" scripts/package_macos.sh
       OLYVO_ARCH=x86_64 OLYVO_BUILD_DMG=1 OLYVO_BUILD_UPDATE_ZIP=1 ... scripts/package_macos.sh

   发布资产分三类，名字不要混淆：
   - **Olyvo-X.Y.Z-arm64.dmg / Olyvo-X.Y.Z-x86_64.dmg**：首次手动安装用磁盘映像，挂载后把 Olyvo.app 拖入 Applications。文件名不带 update 后缀。
   - **Olyvo-X.Y.Z-arm64-update.zip / Olyvo-X.Y.Z-x86_64-update.zip**：应用内更新器消费的完整 Olyvo.app 压缩包，不是差量补丁；也在签名/公证之后创建。首次安装者优先用 DMG，无需手动下载 update.zip。
   - **olyvo-update.json**：更新清单，由应用内更新器自动读取。

   缺少签名凭据时脚本仍可以生成未签名的本地测试包。
3. 写 release notes 文件，然后生成清单并核对公钥（脚本会拒绝错误签名）：

       python3 scripts/make_update_manifest.py --version X.Y.Z \
         --notes-file release-notes.md \
         --url-base https://github.com/Lhy723/olyvo/releases/download/vX.Y.Z \
         --artifact macos-aarch64=target/package/Olyvo-X.Y.Z-arm64-update.zip \
         --artifact macos-x86_64=target/package/Olyvo-X.Y.Z-x86_64-update.zip \
         --private-key "$HOME/.config/olyvo/release/update-signing-key.pem" \
         --verify-key assets/update-signing-public.pem \
         --output target/package/olyvo-update.json

4. 把所有 DMG、*-update.zip、olyvo-update.json（以及按需生成的 SHA256SUMS）上传到同一个 **最新非预发布** GitHub Release，并确认 https://github.com/Lhy723/olyvo/releases/latest/download/olyvo-update.json 返回刚生成的清单。latest URL 只指向最新非预发布 release，所以不要用 prerelease 发布 feed；不要上传到旧 release 后就期待它被访问到。若清单里的 URL 使用了 tag 路径，目标 tag 必须与已上传一致。
5. 验证 olyvo-update.json 的 payload 解码后 version、targets、sha256 与实际资产一致；用全新安装的旧版本手动走一次检查 → 下载 → 安装重启 → 再检查显示已是最新。

私钥生成（仅发布者机器；不要提交）：

    umask 077
    mkdir -p "$HOME/.config/olyvo/release"
    openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -out "$HOME/.config/olyvo/release/update-signing-key.pem"
    openssl pkey -in "$HOME/.config/olyvo/release/update-signing-key.pem" -pubout -out assets/update-signing-public.pem

实现配套的公钥位于 [assets/update-signing-public.pem](../assets/update-signing-public.pem)。私钥不入库。GitHub 仓库已配置 Actions secret `OLYVO_UPDATE_SIGNING_KEY`（PKCS#8 PEM 文本）；在本地或 CI 中将其写入临时 0600 文件后再交给签名脚本，并用 openssl dgst -sha256 -verify 与提交的公钥比对。若重新生成私钥，必须同时替换提交的公钥，并记住旧版本无法验证新的 feed。

## 本机测试与验证

- cargo test -p olyvo-update：版本、签名信封、篡改拒绝、zip 条目、解压后 bundle 检查、安装成功/回滚（用临时 RSA 密钥）。
- cargo test -p olyvo-desktop：设置持久化与更新服务的 HTTP/下载边界。
- 端到端手测：OLYVO_UPDATE_FEED_URL=http://127.0.0.1:<port>/olyvo-update.json 指向本机脚本启动的静态服务；用发布脚本把临时版本签名成 feed 与 zip。真实安装替换需要一个已打包的 .app（不是裸 cargo run），并且旧/新 bundle 的 Info.plist 版本与 feed 匹配。生产 feed 不配置时显示无法检查，当前版本不变。

状态目录（~/Library/Application Support/Olyvo/updates/，Linux $XDG_DATA_HOME/olyvo/updates/）：

- staging/<version>-<generation>/：下载 zip 与解压后的 app；成功安装后删除。
- apply-<token>.json、confirm-<token>：安装 helper 的请求与确认标记；helper 消费后删除。
- last-result.json：最近一次安装结果；被下一进程读取一次后删除。只包含版本号、结果与固定中文原因，不含路径或凭据。

## 已知限制与后续

- 只在 macOS 编译/运行；没有 Windows/Linux 更新器。
- 没做差量下载、静默安装、自动重试、并发多任务检查或断点续传；下载中断会丢弃部分文件，用户重试即可。
- 未配置 macOS codesign/notarization 时，更新包仍可由签名清单验证，但系统 Gatekeeper 对离开隔离属性的包的行为未由本功能保证；正式发布按 docs/DEVELOPMENT.md 的签名流程执行。
- 若 app 从只读卷或被系统移位的路径启动，替换 fail 在改动前并给出错误，不会破坏旧 bundle。
