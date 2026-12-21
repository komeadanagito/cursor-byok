//! Narrow-screen workspace overflow menu exposing Checkpoints, Handoff, Find, and Switch Computer.
import {
  ArrowRightLeftIcon,
  HistoryIcon,
  MonitorIcon,
  MoreHorizontalIcon,
  SearchIcon,
} from "lucide-react";
import { useState } from "react";

import { Button } from "~/components/ui/button";
import { Popover, PopoverOption, PopoverPopup, PopoverTrigger } from "~/components/ui/popover";
import { getCopy } from "~/lib/i18n";
import { useMobileStore } from "~/transport/mobileStore";
import { useRemoteStore } from "~/transport/store";

export function MobileHeaderMenu({ canHandoff }: { canHandoff: boolean }) {
  const locale = useRemoteStore((s) => s.locale);
  const place = useRemoteStore((s) => s.place);
  const checkpoints = useRemoteStore((s) => s.checkpoints);
  const disconnect = useRemoteStore((s) => s.disconnect);
  const setDiffTab = useRemoteStore((s) => s.setDiffTab);
  const setDiffPanelOpen = useRemoteStore((s) => s.setDiffPanelOpen);
  const setHandoffOpen = useRemoteStore((s) => s.setHandoffOpen);
  const setThreadFindOpen = useRemoteStore((s) => s.setThreadFindOpen);

  const mobileMode = useMobileStore((s) => s.mobileMode);
  const leaveWorkspace = useMobileStore((s) => s.leaveWorkspace);

  const copy = getCopy(locale);
  const [open, setOpen] = useState(false);

  if (!place && !mobileMode) return null;

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <Button
            variant="ghost"
            size="icon-sm-pill"
            aria-label={copy.mobile.moreActions}
            className="q-capsule sm:hidden"
          />
        }
      >
        <MoreHorizontalIcon className="size-4" />
      </PopoverTrigger>
      <PopoverPopup side="bottom" align="end" className="w-52">
        {place ? (
          <PopoverOption
            icon={<SearchIcon className="size-3.5" />}
            label={copy.find.open}
            onClick={() => {
              setOpen(false);
              setThreadFindOpen(true);
            }}
          />
        ) : null}
        {place?.kind === "session" ? (
          <PopoverOption
            icon={<HistoryIcon className="size-3.5" />}
            label={`${copy.diff.checkpointsTab}${checkpoints.length ? ` (${checkpoints.length})` : ""}`}
            onClick={() => {
              setOpen(false);
              setDiffTab("checkpoints");
              setDiffPanelOpen(true);
            }}
          />
        ) : null}
        {canHandoff ? (
          <PopoverOption
            icon={<ArrowRightLeftIcon className="size-3.5" />}
            label={copy.handoff.title}
            onClick={() => {
              setOpen(false);
              setHandoffOpen(true);
            }}
          />
        ) : null}
        {mobileMode ? (
          <PopoverOption
            icon={<MonitorIcon className="size-3.5" />}
            label={copy.mobile.switchComputer}
            onClick={() => {
              setOpen(false);
              leaveWorkspace(disconnect);
            }}
          />
        ) : null}
      </PopoverPopup>
    </Popover>
  );
}
