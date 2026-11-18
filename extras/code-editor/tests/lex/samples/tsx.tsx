import * as React from 'react';

interface Props { label: string; count?: number }

export const Button: React.FC<Props> = ({ label, count = 0 }) => {
  return <button disabled={count > 3} data-x="y">{label}: {count}</button>;
};
