// 统一的 localStorage 读写层（方案 02 §4.2 / §5「core/storage.js 收编重复的 localStorage 读写」）。
//
// 以前每个调用点各自写 try/catch + JSON.parse + 默认值兜底（隐私模式/配额满/存储被禁时
// 各自处理，写法还不一致）。这里收成一组纯函数：读失败一律返回 fallback，写失败返回
// false，不抛异常、不打日志。
//
// 规范（frontend-guard 第 7 条校验）：只有 core/storage.js 可以引用 localStorage；
// core/ 下其他模块（如 i18n.js）与 features/ 都要经这里读写。store/ 则完全不碰存储
// （持久化由 features 或 classic 侧调用本模块完成）。
//
// 本文件在 Node 单测里直接 import：`localStorage` 未定义时 storage() 返回 null，
// 所有读取走 fallback，不依赖浏览器环境。

function storage() {
  try {
    return typeof localStorage !== 'undefined' && localStorage ? localStorage : null;
  } catch (error) {
    // 某些隐私模式下连访问 localStorage 本身都会抛 SecurityError。
    return null;
  }
}

/** 读原始字符串；缺失或读失败返回 null。 */
export function readRaw(key) {
  const store = storage();
  if (!store) return null;
  try {
    const value = store.getItem(key);
    return typeof value === 'string' ? value : null;
  } catch (error) {
    return null;
  }
}

/** 写原始字符串；成功返回 true。 */
export function writeRaw(key, value) {
  const store = storage();
  if (!store) return false;
  try {
    store.setItem(key, String(value));
    return true;
  } catch (error) {
    return false;
  }
}

/** 删除键；成功返回 true（键不存在也算成功）。 */
export function removeRaw(key) {
  const store = storage();
  if (!store) return false;
  try {
    store.removeItem(key);
    return true;
  } catch (error) {
    return false;
  }
}

/** 读 JSON；缺失、解析失败或解析出 null/undefined 时返回 fallback（不拷贝 fallback）。 */
export function readJson(key, fallback = null) {
  const raw = readRaw(key);
  if (raw === null) return fallback;
  try {
    const parsed = JSON.parse(raw);
    return parsed === null || parsed === undefined ? fallback : parsed;
  } catch (error) {
    return fallback;
  }
}

/** 写 JSON；序列化失败（循环引用等）或写入失败返回 false。 */
export function writeJson(key, value) {
  let text;
  try {
    text = JSON.stringify(value);
  } catch (error) {
    return false;
  }
  if (typeof text !== 'string') return false;
  return writeRaw(key, text);
}

/** 读布尔（约定 '1' = true，其余 = false）；键不存在返回 fallback。 */
export function readBoolean(key, fallback = false) {
  const raw = readRaw(key);
  if (raw === null) return !!fallback;
  return raw === '1';
}

/** 写布尔（'1' / '0'）。 */
export function writeBoolean(key, on) {
  return writeRaw(key, on ? '1' : '0');
}

/**
 * 读数字并夹到 [min, max]；缺失或 NaN 返回 fallback。
 * 用 parseFloat 与原 readSavedVolume() 的语义保持一致（'0.5abc' → 0.5）。
 */
export function readNumber(key, fallback = 0, min = -Infinity, max = Infinity) {
  const raw = readRaw(key);
  if (raw === null || raw === '') return fallback;
  const value = parseFloat(raw);
  if (!isFinite(value)) return fallback;
  return Math.max(min, Math.min(max, value));
}
