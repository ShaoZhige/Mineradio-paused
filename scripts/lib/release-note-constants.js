/**
 * `server/server.js` 里 release-note 相关的模块级常量。
 *
 * ## 为什么单独一个文件
 *
 * 录制器要把这些常量拼进一段**模板字符串**当 preamble，再 eval 成探针模块。
 * 而模板字符串会吃掉一层反斜杠（`\d` → `d`、`\\d` → `\d`），写正则极易错层 ——
 * 我第一次就写错了，正则全废，而废掉的后果极其隐蔽：样板行不过滤 → notes 多一条 →
 * 应答看起来"正常"，只是摘要错了，测试还绿着。
 *
 * 所以常量放这个普通文件里，录制器 `require` 它、`JSON.stringify` 后注入，
 * 反斜杠只在 JSON 层转义一次，肉眼可验。
 *
 * ## 与 server.js 的行号对应
 *
 * | 常量 | server.js |
 * |---|---|
 * | `RELEASE_NOTE_LIMIT` | 595 |
 * | `RELEASE_NOTE_MAX_CHARS` | 596 |
 * | `RELEASE_NOTE_SUMMARY_CHARS` | 597 |
 * | `RELEASE_DOWNLOAD_HEADING` | 607 |
 * | `RELEASE_BOILERPLATE_LABEL` | 608 |
 * | `RELEASE_ASSET_NAME` | 609 |
 * | `RELEASE_TITLE_LINE` | 610 |
 * | `RELEASE_CHECKSUM_LINE` | 611 |
 *
 * `update-check:check` 会把这份与 `server.js` 逐字比对，漂了就红。
 */

const RELEASE_NOTE_LIMIT = 30;
const RELEASE_NOTE_MAX_CHARS = 320;
const RELEASE_NOTE_SUMMARY_CHARS = 96;
const RELEASE_DOWNLOAD_HEADING = /^#{1,6}\s*(下载|下载与校验|下载地址)\s*$/;
const RELEASE_BOILERPLATE_LABEL = /^(完整安装包|安装包|补丁包|快速补丁|SHA-?256\s*校验文件|校验文件|校验和)\s*[：:]/i;
const RELEASE_ASSET_NAME = /Mineradio-\d+(?:\.\d+)*[A-Za-z0-9.-]*-(?:Setup\.exe|SHA256SUMS\.txt)/i;
const RELEASE_TITLE_LINE = /^Mineradio\s+v?\d+(?:\.\d+)*$/i;
const RELEASE_CHECKSUM_LINE = /^[0-9a-f]{32,128}\s{1,}\S+/i;

/** 探针 preamble 用的源码片段（已把每个常量的字面量渲染好）。 */
function preambleSource() {
  // `String(regex)` 给出 `/源/标志` 形态，可直接写进源码。
  return [
    `const RELEASE_NOTE_LIMIT = ${RELEASE_NOTE_LIMIT};`,
    `const RELEASE_NOTE_MAX_CHARS = ${RELEASE_NOTE_MAX_CHARS};`,
    `const RELEASE_NOTE_SUMMARY_CHARS = ${RELEASE_NOTE_SUMMARY_CHARS};`,
    `const RELEASE_DOWNLOAD_HEADING = ${RELEASE_DOWNLOAD_HEADING.toString()};`,
    `const RELEASE_BOILERPLATE_LABEL = ${RELEASE_BOILERPLATE_LABEL.toString()};`,
    `const RELEASE_ASSET_NAME = ${RELEASE_ASSET_NAME.toString()};`,
    `const RELEASE_TITLE_LINE = ${RELEASE_TITLE_LINE.toString()};`,
    `const RELEASE_CHECKSUM_LINE = ${RELEASE_CHECKSUM_LINE.toString()};`,
  ].join('\n');
}

module.exports = {
  RELEASE_NOTE_LIMIT,
  RELEASE_NOTE_MAX_CHARS,
  RELEASE_NOTE_SUMMARY_CHARS,
  RELEASE_DOWNLOAD_HEADING,
  RELEASE_BOILERPLATE_LABEL,
  RELEASE_ASSET_NAME,
  RELEASE_TITLE_LINE,
  RELEASE_CHECKSUM_LINE,
  preambleSource,
};
