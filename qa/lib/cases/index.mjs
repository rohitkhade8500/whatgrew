import { validFixtureCases, invalidFixtureCases } from './fixture-cases.mjs';
import { generatedCases } from './generated-cases.mjs';
import { behaviorCases, cliErrorCases } from './behavior-cases.mjs';
import { recordArgCases } from './record-args-cases.mjs';

// Every case needs the CLI binary: run(ctx) with ctx = { bin, sandbox }.
export const binaryCases = () => [
  ...validFixtureCases(),
  ...generatedCases(),
  ...invalidFixtureCases(),
  ...behaviorCases(),
  ...cliErrorCases(),
  ...recordArgCases(),
];
