// Settings: notice on sections a non-admin can only read.
import { Alert } from "@rivetjs/ui/alert";

export function AdminOnly() {
  return (
    <Alert status="warning" class="mb-4">
      <Alert.Indicator />
      <Alert.Content>
        <Alert.Title>Administrator only</Alert.Title>
        <Alert.Description>
          Ask an administrator to change these settings.
        </Alert.Description>
      </Alert.Content>
    </Alert>
  );
}
