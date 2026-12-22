import { flushPromises, mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { defineComponent, h, nextTick, reactive } from 'vue';

import { ApiError } from '../../api/client';
import { useConfirmStore } from '../../stores/confirm';
import { useToastStore } from '../../stores/toasts';
import UiButton from './UiButton.vue';
import UiConfirm from './UiConfirm.vue';
import UiField from './UiField.vue';
import UiLogViewer from './UiLogViewer.vue';
import UiModal from './UiModal.vue';
import UiToggle from './UiToggle.vue';

beforeEach(() => {
  setActivePinia(createPinia());
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('UiButton', () => {
  it('cannot be pressed again while busy, and is no submit button by accident', () => {
    const b = mount(UiButton, { props: { busy: true } }).element as HTMLButtonElement;
    expect(b.disabled).toBe(true);
    expect(b.type).toBe('button');
  });
});

describe('UiModal', () => {
  const open = () =>
    mount(UiModal, {
      props: { open: true, title: 'T' },
      slots: { default: '<input>' },
      attachTo: document.body,
    });

  it('opens and closes with the prop, and drops its content', async () => {
    const w = open();
    const dialog = w.element as HTMLDialogElement;
    expect(dialog.open).toBe(true);
    await w.setProps({ open: false });
    expect(dialog.open).toBe(false);
    expect(w.find('input').exists()).toBe(false);
    expect(w.emitted('close')).toBeUndefined();
    w.unmount();
  });

  it('asks the parent on Esc and on the close button instead of closing itself', async () => {
    const w = open();
    const esc = new Event('cancel', { cancelable: true });
    w.element.dispatchEvent(esc);
    expect(esc.defaultPrevented).toBe(true);
    await w.get('[aria-label="Close"]').trigger('click');
    expect(w.emitted('close')).toHaveLength(2);
    w.unmount();
  });
});

describe('confirm', () => {
  const question = { title: 'Reboot?', message: 'Hallway goes dark.', action: 'Reboot' };

  it('resolves with the answer', async () => {
    const w = mount(UiConfirm, { attachTo: document.body });
    const store = useConfirmStore();

    const yes = store.ask(question);
    await nextTick();
    expect(w.text()).toContain('Hallway goes dark.');
    await w.get('[data-test="confirm"]').trigger('click');
    await expect(yes).resolves.toBe(true);

    const closed = store.ask(question);
    await nextTick();
    await w.get('[aria-label="Close"]').trigger('click');
    await expect(closed).resolves.toBe(false);
    w.unmount();
  });

  it('answers no to a question that another one replaces', async () => {
    const store = useConfirmStore();
    const first = store.ask(question);
    void store.ask({ ...question, title: 'Delete?' });
    await expect(first).resolves.toBe(false);
    expect(store.current?.title).toBe('Delete?');
  });
});

describe('toasts', () => {
  it('go away by themselves, errors last', () => {
    vi.useFakeTimers();
    const toasts = useToastStore();
    toasts.show('error', 'bad');
    toasts.show('success', 'good');
    vi.advanceTimersByTime(4_000);
    expect(toasts.items.map((t) => t.text)).toEqual(['bad']);
    vi.advanceTimersByTime(5_000);
    expect(toasts.items).toEqual([]);
  });

  it('stay quiet about a 401 and an abort, which are handled elsewhere', () => {
    vi.useFakeTimers();
    const toasts = useToastStore();
    toasts.failure(new ApiError(401, 'not authenticated'));
    toasts.failure(new DOMException('aborted', 'AbortError'));
    expect(toasts.items).toEqual([]);
    toasts.failure(new ApiError(502, 'agent said no'));
    expect(toasts.items.map((t) => t.text)).toEqual(['agent said no']);
  });
});

describe('UiField', () => {
  it('ties the label and the error to the input', async () => {
    const w = mount(UiField, {
      props: { label: 'Name', hint: 'Short.', modelValue: 'x' },
      attrs: { name: 'n' },
    });
    const input = w.get('input');
    expect(w.get('label').attributes('for')).toBe(input.attributes('id'));
    expect(input.attributes('name')).toBe('n');
    await w.setProps({ error: 'Too long.' });
    const note = w.get('.note');
    expect(note.text()).toBe('Too long.');
    expect(input.attributes('aria-describedby')).toBe(note.attributes('id'));
    expect(input.attributes('aria-invalid')).toBe('true');
    await input.setValue('y');
    expect(w.emitted('update:modelValue')).toEqual([['y']]);
  });
});

describe('UiToggle', () => {
  it('is a switch that updates its model', async () => {
    const w = mount(UiToggle, { props: { label: 'On', modelValue: false } });
    await w.get('[role="switch"]').setValue(true);
    expect(w.emitted('update:modelValue')).toEqual([[true]]);
  });
});

describe('UiLogViewer', () => {
  /** happy-dom has no layout: pretend 1000px of text in a 200px box. */
  function sized(el: Element) {
    Object.defineProperty(el, 'scrollHeight', { value: 1000 });
    Object.defineProperty(el, 'clientHeight', { value: 200 });
  }

  it('follows the end until the reader scrolls up, and again from the end', async () => {
    const w = mount(UiLogViewer, { props: { label: 'apt', lines: ['a'] } });
    const pre = w.get('pre');
    sized(pre.element);
    pre.element.scrollTop = 800;
    await w.setProps({ lines: ['a', 'b'] });
    expect(pre.element.scrollTop).toBe(1000);

    // No scroll event here: a line may arrive before the browser sends it.
    pre.element.scrollTop = 100;
    await w.setProps({ lines: ['a', 'b', 'c'] });
    expect(pre.element.scrollTop).toBe(100);

    pre.element.scrollTop = 790;
    await w.setProps({ lines: ['a', 'b', 'c', 'd'] });
    expect(pre.element.scrollTop).toBe(1000);
  });

  it('notices lines pushed onto the same array, and shows them as text', async () => {
    const lines = reactive(['<b>x</b>']);
    const w = mount(defineComponent(() => () => h(UiLogViewer, { label: 'apt', lines })));
    lines.push('y');
    await nextTick();
    expect(w.get('pre').element.textContent).toBe('<b>x</b>\ny');
  });

  it('copies everything, also without the clipboard API (plain http)', async () => {
    const w = mount(UiLogViewer, {
      props: { label: 'apt', lines: ['a', 'b'] },
      attachTo: document.body,
    });
    const writeText = vi.fn(async () => {});
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    await w.get('[data-test="copy"]').trigger('click');
    await flushPromises();
    expect(writeText).toHaveBeenCalledWith('a\nb');
    expect(w.text()).toContain('Copied');

    vi.stubGlobal('navigator', {});
    let copied = '';
    document.execCommand = vi.fn(() => {
      copied = w.get('textarea').element.value;
      return true;
    });
    await w.get('[data-test="copy"]').trigger('click');
    await flushPromises();
    expect(copied).toBe('a\nb');
    expect(w.find('textarea').exists()).toBe(false);
    w.unmount();
  });
});
