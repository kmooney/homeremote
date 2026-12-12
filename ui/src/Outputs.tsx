import { FOLLOWS_MAIN, outputOf, type Command, type Device, type Output } from "./api";

/**
 * What the rooms are called. The receiver has names for its zones too, but
 * cuts them at ten characters ("Living Roo").
 */
export const ZONE_NAMES = { main: "Living room", zone2: "Kitchen" } as const;

export const OUTPUT_NAMES: Record<Output, string> = {
  main: ZONE_NAMES.main,
  zone2: ZONE_NAMES.zone2,
  both: "Both",
};

interface Props {
  device: Device | null;
  onSend: (deviceId: string, command: Command) => void;
}

/**
 * Which rooms the receiver plays in. Shown only once the receiver has reported
 * a second zone.
 */
export function Outputs({ device, onSend }: Props) {
  const zone2 = device?.state.zone2;
  if (!device || !zone2) return null;

  const off = device.state.power === false && zone2.power === false;
  // Off, the living room is what comes on: power-on is the main zone alone.
  const current = off ? "main" : outputOf(device.state);
  const label = (code: string | null) =>
    device.inputs.find((i) => i.code === code)?.label ?? code ?? "?";

  // The states the three buttons don't cover, said plainly rather than
  // leaving no button lit and no reason why.
  let note: string | null = null;
  if (off) {
    note = `Off — turns on in the ${ZONE_NAMES.main.toLowerCase()}`;
  } else if (current === null && device.state.power && zone2.power && zone2.input !== FOLLOWS_MAIN) {
    note = `${ZONE_NAMES.zone2} is playing ${label(zone2.input)} on its own`;
  }

  return (
    <div className="card">
      <h2>Output</h2>
      <div className="outputs">
        {(["main", "zone2", "both"] as const).map((output) => (
          <button
            key={output}
            className="input"
            aria-current={current === output}
            disabled={!device.state.reachable}
            onClick={() => onSend(device.id, { output })}
          >
            {OUTPUT_NAMES[output]}
          </button>
        ))}
      </div>
      {note && <p className="output-note">{note}</p>}
    </div>
  );
}
