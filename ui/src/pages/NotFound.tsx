import { Button } from "@rivetjs/ui/button";
import { Compass } from "lucide";
import { Empty } from "../components/common.tsx";
import { navigate } from "../router.ts";

export function NotFound() {
  return (
    <Empty
      icon={Compass}
      title="Page not found"
      description="This address does not match any page."
      action={
        <Button variant="secondary" onPress={() => navigate("/")}>
          Go to overview
        </Button>
      }
    />
  );
}
