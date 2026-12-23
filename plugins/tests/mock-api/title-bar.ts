import type { RawTitleBar, TitleBarButtonSpec } from "@sunrise/sdk";

export function createMockTitleBar() {
  const buttons = new Map<string, TitleBarButtonSpec>();
  const raw: RawTitleBar = {
    addTitleBarButton(buttonJson) {
      const button: TitleBarButtonSpec = JSON.parse(buttonJson);
      buttons.set(button.button_id, button);
    },
    removeTitleBarButton: (buttonId) => void buttons.delete(buttonId),
  };
  return { raw, buttons };
}
