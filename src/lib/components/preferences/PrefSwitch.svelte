<script lang="ts">
  /** The on/off switch used all over Preferences. */
  interface Props {
    id?: string;
    on: boolean;
    /** What a screen reader calls it, unless a label names it. */
    label?: string;
    labelledby?: string;
    disabled?: boolean;
    /** Some but not all of what it stands for is on: the knob parks mid-way. */
    partial?: boolean;
    onchange: (on: boolean) => unknown;
  }

  let { id, on, label, labelledby, disabled = false, partial = false, onchange }: Props = $props();

  function flip() {
    // `disabled` alone doesn't hold: WebKit still runs this for a click dispatched at a disabled
    // button, which would change the saved value while the switch shows off.
    if (!disabled) void onchange(!on);
  }
</script>

<button
  {id}
  type="button"
  class="switch"
  class:on
  class:partial
  {disabled}
  onclick={flip}
  aria-pressed={partial ? 'mixed' : on}
  aria-label={label}
  aria-labelledby={labelledby}
>
  <span class="knob"></span>
</button>

<style>
  .switch {
    background: var(--bg-light);
    border: none;
    border-radius: 11px;
    cursor: pointer;
    flex: none;
    height: 22px;
    padding: 0;
    position: relative;
    transition: background-color 0.2s;
    width: 40px;
  }

  .switch.on {
    background: var(--accent);
  }

  .switch.partial {
    background: var(--bg-light);
    box-shadow: inset 0 0 0 1px var(--accent);
  }

  .switch:disabled {
    cursor: default;
    opacity: 0.5;
  }

  .knob {
    background: white;
    border-radius: 50%;
    height: 18px;
    left: 2px;
    position: absolute;
    top: 2px;
    transition: transform 0.2s;
    width: 18px;
  }

  .on .knob {
    transform: translateX(18px);
  }

  .partial .knob {
    background: var(--accent);
    transform: translateX(9px);
  }

  @media (prefers-reduced-motion: reduce) {
    .switch,
    .knob {
      transition: none;
    }
  }
</style>
