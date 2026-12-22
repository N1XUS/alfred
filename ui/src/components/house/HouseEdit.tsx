// i18n: strict
// "Edit house" menu over an existing plan (admins): edit rooms and floors by hand (edit/PlanEditor.tsx), upload a new floor plan in place of the stored one (devices
// keep their spot by room name, the replacement can be undone until the next change), redo the house questions
// (onboarding.restart keeps the plan), or undo the last replacement.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { Label } from "@rivetjs/ui/label";
import { Modal } from "@rivetjs/ui/modal";
import { FileUp, MessageCircleQuestion, PencilRuler, SquareDashedMousePointer, Undo2 } from "lucide";
import { house } from "../../api/house.ts";
import { restartInterview } from "../../api/interview.ts";
import { attempt, isAdmin } from "../../api/store.ts";
import { navigate } from "../../router.ts";
import { t } from "../../lib/i18n.ts";
import { confirm } from "../confirm.tsx";
import { Tip } from "../Tip.tsx";
import { HousePrompt, undoReplace } from "./HouseImport.tsx";
import { PlanEditor } from "./edit/PlanEditor.tsx";

async function redoQuestions(): Promise<void> {
  const ok = await confirm({ title: t("home.edit.redo_title"), body: t("home.edit.redo_body"), confirmLabel: t("home.edit.redo_confirm"), danger: false });
  if (ok && (await attempt(() => restartInterview(), t("home.edit.redo_failed")))) navigate("/");
}

/** `glass`: the round glass chip of the Home page's corner tools; otherwise a small secondary button. */
export function HouseEditMenu(props: { glass?: boolean }) {
  const uploadOpen = signal(false);
  const editorOpen = signal(false);
  const shown = computed(() => isAdmin() && !!house()?.plan);
  const canUndo = computed(() => !!house()?.can_undo);
  const onAction = (k: string | number) => {
    if (k === "rooms") editorOpen.set(true);
    else if (k === "upload") uploadOpen.set(true);
    else if (k === "questions") void redoQuestions();
    else if (k === "undo") void undoReplace();
  };
  return (
    <>
      {shown() && (
        <Dropdown>
          <Tip label={t("home.edit.menu")}>
            <Button
              isIconOnly
              size="sm"
              variant="secondary"
              class={props.glass ? "glass-chip home-tool rounded-full" : "shadow-sm"}
              aria-label={t("home.edit.menu")}
            >
              <Icon icon={PencilRuler} size={16} />
            </Button>
          </Tip>
          <Dropdown.Popover placement="bottom start">
            <Dropdown.Menu aria-label={t("home.edit.menu")} onAction={onAction}>
              <Dropdown.Item id="rooms" textValue={t("home.edit.rooms")}>
                <Icon icon={SquareDashedMousePointer} size={16} />
                <Label>{t("home.edit.rooms")}</Label>
              </Dropdown.Item>
              <Dropdown.Item id="upload" textValue={t("home.edit.upload")}>
                <Icon icon={FileUp} size={16} />
                <Label>{t("home.edit.upload")}</Label>
              </Dropdown.Item>
              <Dropdown.Item id="questions" textValue={t("home.edit.redo")}>
                <Icon icon={MessageCircleQuestion} size={16} />
                <Label>{t("home.edit.redo")}</Label>
              </Dropdown.Item>
              {canUndo() ? (
                <Dropdown.Item id="undo" textValue={t("home.edit.undo_replace")}>
                  <Icon icon={Undo2} size={16} />
                  <Label>{t("home.edit.undo_replace")}</Label>
                </Dropdown.Item>
              ) : null}
            </Dropdown.Menu>
          </Dropdown.Popover>
        </Dropdown>
      )}
      <PlanEditor open={editorOpen} />
      <Modal.Content isOpen={uploadOpen} size="lg">
        <Modal.Header>{t("home.edit.upload")}</Modal.Header>
        <Modal.Body>
          <HousePrompt variant="replace" onDone={() => uploadOpen.set(false)} />
        </Modal.Body>
      </Modal.Content>
    </>
  );
}
