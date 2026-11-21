import { describe, expect, it } from 'vitest';

// 项目未装 @types/node；测试在 Node 下运行（cwd 为仓库根），这里只需要读一个文本文件。
// @ts-expect-error node:fs 无类型声明
import { readFileSync } from 'node:fs';
const css: string = readFileSync('src/styles/tokens.css', 'utf8');

/** 取某个选择器块里的 `--name: value` 声明。 */
const declarations = (selector: string): Record<string, string> => {
  const start = css.indexOf(`${selector} {`);
  expect(start, `缺少 ${selector}`).toBeGreaterThanOrEqual(0);
  const body = css.slice(start, css.indexOf('\n}', start));
  const out: Record<string, string> = {};
  for (const m of body.matchAll(/(--[a-z0-9-]+):\s*([^;]+);/g)) out[m[1]] = m[2].trim();
  return out;
};

const rgb = (hex: string): [number, number, number] => {
  const h = hex.replace('#', '');
  return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16)) as [number, number, number];
};

describe('设计令牌', () => {
  it('品牌蓝保持不变（与 logo 一组）', () => {
    const light = declarations(':root');
    expect(light['--color-primary']).toBe('#0094f7');
    expect(light['--color-primary-strong']).toBe('#0071e3');
    expect(light['--color-primary-hover']).toBe('#005bb5');
    expect(light['--color-primary-soft']).toBe('#eaf4ff');
    expect(light['--color-primary-border']).toBe('#cfe6ff');
    // 暗色不得重新定义品牌主色本身
    const dark = declarations(":root[data-theme='dark']");
    expect(dark['--color-primary']).toBeUndefined();
    expect(dark['--color-primary-strong']).toBeUndefined();
  });

  it('暗色模式的中性色（页面 / 表面 / 边框 / 文字）全部是 R=G=B 的正灰', () => {
    const dark = declarations(":root[data-theme='dark']");
    const neutral = Object.entries(dark).filter(([name]) =>
      /^--color-(page|surface|surface-soft|surface-muted|surface-disabled|hover|border|border-soft|border-strong|text|text-muted|text-subtle|code|sidebar)$/.test(name),
    );
    expect(neutral.length).toBeGreaterThanOrEqual(13);
    for (const [name, value] of neutral) {
      expect(value, name).toMatch(/^#[0-9a-f]{6}$/);
      const [r, g, b] = rgb(value);
      expect([name, r === g && g === b], `${name} = ${value} 不是正灰`).toEqual([name, true]);
    }
  });

  it('暗色遮罩与阴影是纯黑半透明', () => {
    const dark = declarations(":root[data-theme='dark']");
    expect(dark['--color-overlay']).toMatch(/^rgba\(0, 0, 0,/);
    expect(dark['--shadow-color']).toMatch(/^rgba\(0, 0, 0,/);
  });

  it('旧别名仍然存在（Pro 依赖）', () => {
    const light = declarations(':root');
    for (const alias of ['--brand', '--blue', '--amber', '--muted', '--line', '--surface', '--surface-muted', '--danger-text']) {
      expect(light[alias], alias).toBeDefined();
    }
  });
});
